//! 验证会话排队、取消边界和恢复时的副作用分类。
use super::{
    RunError, interruption_policy,
    queue::{TurnQueues, TurnWork},
};
use crate::events::step_log::StepLog;
use crate::{
    agent::DEFAULT_AGENT_ID,
    store::{SqliteStore, StepKind},
};
use serde_json::json;
use std::{path::Path, sync::Arc};

fn work(run_id: i64) -> TurnWork {
    TurnWork {
        share_images_with: None,
        images: vec![],
        running_model: Default::default(),
        permission_mode: Default::default(),
        run_id,
        agent_id: DEFAULT_AGENT_ID,
        message: format!("turn-{run_id}"),
        workspace_id: None,
        inference: None,
        approvals: None,
        partial: Default::default(),
        commentary: Default::default(),
        steering: Default::default(),
        cancel: Default::default(),
        observation: crate::events::RunObservation::new(1, run_id, None),
    }
}

fn claim(queue: &mut TurnQueues) -> Vec<i64> {
    queue.claim().iter().map(|(_, work)| work.run_id).collect()
}

#[test]
fn every_chat_can_start_but_only_its_head_runs() {
    let mut q = TurnQueues::new(16);
    for id in 1..=15 {
        q.push(id, work(id), None);
    }
    q.push(1, work(16), None);
    assert!(q.full());
    let mut started = claim(&mut q);
    started.sort_unstable();
    assert_eq!(started, (1..=15).collect::<Vec<_>>());
    assert!(q.full());
    assert!(claim(&mut q).is_empty());
    q.take_head(1);
    assert!(!q.full());
    assert_eq!(claim(&mut q), [16]);
    assert!(claim(&mut q).is_empty());
}

#[test]
fn failed_cancellation_keeps_queue_and_running_turn_intact() {
    let mut q = TurnQueues::new(2);
    let active = work(1);
    let active_observation = Arc::clone(&active.observation);
    q.push(10, active, None);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let queued = work(2);
    let queued_observation = Arc::clone(&queued.observation);
    q.push(10, queued, Some(tx));
    let turn = q.claim().pop().unwrap().1;
    assert!(
        q.cancel(10, 1, |_| Err(RunError::Internal("写入中断".into())))
            .is_err()
    );
    assert!(!turn.cancel.is_cancelled());
    assert_eq!(
        active_observation.status(),
        crate::events::RunStatus::Queued
    );
    q.cancel(10, 2, |active| {
        assert!(!active);
        Ok(())
    })
    .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Err(RunError::Conflict(_)))));
    assert_eq!(
        queued_observation.status(),
        crate::events::RunStatus::Cancelled
    );
    q.cancel(10, 1, |active| {
        assert!(active);
        Ok(())
    })
    .unwrap();
    assert!(turn.cancel.is_cancelled());
    assert_eq!(
        active_observation.status(),
        crate::events::RunStatus::Stopping
    );
    assert!(!q.idle());
    assert!(q.claim().is_empty());
    q.take_head(10);
    assert!(q.idle());
}

#[test]
fn crash_and_pause_share_the_same_interruption_rules() {
    let s = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
    let read_only = interruption_policy();
    for crash in [false, true] {
        let chat = s.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let run = s
            .create_run(chat, DEFAULT_AGENT_ID, None, "test", &json!({}))
            .unwrap();
        for (kind, name) in [
            (StepKind::Approval, "test_wait"),
            (StepKind::Tool, "read_file"),
            (StepKind::Tool, "load_skill"),
            (StepKind::Tool, "edit_file"),
            (StepKind::Tool, "external"),
        ] {
            s.begin_step(run, DEFAULT_AGENT_ID, kind, name, None, None)
                .unwrap();
        }
        if crash {
            s.interrupt_abandoned_runs(&read_only).unwrap();
        } else {
            s.set_run_status(run, "paused", None, &read_only).unwrap();
        }
        let rows = s.runs(chat, true).unwrap();
        let statuses: Vec<_> = rows[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            [
                "not_executed",
                "interrupted",
                "interrupted",
                "unknown",
                "unknown"
            ]
        );
    }
}

mod handle_api {
    use super::*;
    use crate::{
        config::{
            Catalog, HostAccess, ModelChoice, ModelConfig, Providers, QueueConfig, test_gateway,
        },
        events::{RunEventKind, RunStatus},
        llm::ModelClient,
        runtime::{RunRequest, RunService},
    };
    use serde_json::Value;
    use std::{collections::BTreeMap, sync::Arc};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::Notify,
        task::JoinHandle,
    };

    fn reply() -> Value {
        json!({"choices":[{
            "finish_reason":"stop",
            "message":{"role":"assistant","content":"done"}
        }]})
    }

    async fn read_request(socket: &mut tokio::net::TcpStream) {
        let mut request = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                return;
            }
            request.extend_from_slice(&buffer[..read]);
            let Some(headers_end) = request.windows(4).position(|window| window == b"\r\n\r\n")
            else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..headers_end]);
            let length = headers
                .lines()
                .find_map(|line| {
                    line.strip_prefix("content-length:")
                        .or_else(|| line.strip_prefix("Content-Length:"))
                })
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if request.len() >= headers_end + 4 + length {
                return;
            }
        }
    }

    async fn model_server(gate: Option<(Arc<Notify>, Arc<Notify>)>) -> (String, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/chat/completions", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                read_request(&mut socket).await;
                if let Some((entered, release)) = &gate {
                    entered.notify_one();
                    release.notified().await;
                }
                let body = reply().to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, server)
    }

    async fn service() -> (Arc<RunService>, SqliteStore, i64, JoinHandle<()>) {
        service_with(None).await
    }

    async fn service_with(
        gate: Option<(Arc<Notify>, Arc<Notify>)>,
    ) -> (Arc<RunService>, SqliteStore, i64, JoinHandle<()>) {
        let (url, server) = model_server(gate).await;
        let catalog = Catalog {
            choices: vec![ModelChoice {
                id: "test".into(),
                label: "test".into(),
                name: "test".into(),
                source: "测试网关".into(),
                source_id: "gateway".into(),
            }],
            gateways: BTreeMap::from([(String::new(), test_gateway(&url))]),
        };
        let model = ModelClient::new(
            ModelConfig {
                catalog: Providers::load(catalog, Path::new(":memory:")).unwrap(),
                local_port: 8000,
                max_concurrency: 1,
            },
            &HostAccess::Standard,
        )
        .await
        .unwrap();
        let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
        let chat = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let service = RunService::new(
            store.clone(),
            model,
            QueueConfig { max_pending: 4 },
            Default::default(),
            HostAccess::Standard,
            crate::runtime::RunOptions {
                compression: None,
                computer_driver: false,
                image_tool: None,
                background: true,
                change_selection: true,
            },
            None,
        )
        .unwrap();
        (service, store, chat, server)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_handle_waits_streams_and_rejects_late_duplicate_snapshots() {
        let (service, store, chat, server) = service().await;
        let mut service_events = service.subscribe();
        let request = RunRequest::new("hi").request_id("request-1");
        let run = service.run(chat, request.clone()).unwrap();
        let mut events = run.subscribe();
        let second = run.clone();
        let (first, repeated) = tokio::join!(run.wait(), second.wait());
        let first = first.unwrap();
        assert_eq!(first, repeated.unwrap());
        assert_eq!(run.status(), RunStatus::Succeeded);
        assert_eq!(first["messages"][1]["content"], "done");

        let mut kinds = Vec::new();
        while let Some(event) = events.next().await {
            kinds.push(event.unwrap().kind);
        }
        assert_eq!(kinds.first(), Some(&RunEventKind::Queued));
        assert!(kinds.contains(&RunEventKind::Started));
        assert!(matches!(
            kinds.last(),
            Some(RunEventKind::Finished {
                status: RunStatus::Succeeded,
                ..
            })
        ));

        let mut service_kinds = Vec::new();
        loop {
            let event =
                tokio::time::timeout(std::time::Duration::from_secs(1), service_events.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            assert_eq!(event.conversation_id, chat);
            let finished = matches!(event.kind, RunEventKind::Finished { .. });
            service_kinds.push(event.kind);
            if finished {
                break;
            }
        }
        assert_eq!(service_kinds.first(), Some(&RunEventKind::Queued));
        assert!(service_kinds.contains(&RunEventKind::Started));
        service.notify_changed(chat, run.id());
        let changed =
            tokio::time::timeout(std::time::Duration::from_secs(1), service_events.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        assert_eq!(changed.conversation_id, chat);
        assert_eq!(changed.run_id, run.id());
        assert_eq!(changed.kind, RunEventKind::StateChanged);

        let attached = service.attach(chat, run.id()).unwrap();
        assert_eq!(attached.id(), run.id());
        assert_eq!(attached.status(), RunStatus::Succeeded);
        assert!(matches!(attached.wait().await, Err(RunError::Conflict(_))));

        let duplicate = service.run(chat, request).unwrap();
        assert!(duplicate.is_duplicate());
        assert_eq!(duplicate.status(), RunStatus::Succeeded);
        assert!(matches!(duplicate.wait().await, Err(RunError::Conflict(_))));
        assert_eq!(store.runs(chat, true).unwrap().len(), 1);

        server.abort();
        service.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn handles_share_active_duplicates_and_cancel_queued_or_running_runs() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (service, store, chat, server) =
            service_with(Some((Arc::clone(&entered), Arc::clone(&release)))).await;
        let request = RunRequest::new("slow").request_id("slow-1");
        let first = service.run(chat, request.clone()).unwrap();
        entered.notified().await;

        let duplicate = service.run(chat, request).unwrap();
        assert!(duplicate.is_duplicate());
        assert_eq!(duplicate.id(), first.id());
        let attached = service.attach(chat, first.id()).unwrap();
        assert_eq!(attached.id(), first.id());
        assert_eq!(attached.status(), RunStatus::Running);

        let queued = service.run(chat, RunRequest::new("queued")).unwrap();
        queued.cancel().unwrap();
        assert_eq!(queued.status(), RunStatus::Cancelled);
        assert!(matches!(queued.wait().await, Err(RunError::Conflict(_))));

        first.cancel().unwrap();
        release.notify_waiters();
        assert!(matches!(first.wait().await, Err(RunError::Conflict(_))));
        assert!(matches!(duplicate.wait().await, Err(RunError::Conflict(_))));
        assert!(matches!(attached.wait().await, Err(RunError::Conflict(_))));
        assert_eq!(first.status(), RunStatus::Cancelled);
        assert_eq!(store.runs(chat, true).unwrap().len(), 2);

        server.abort();
        service.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_interrupts_waiters_and_rejects_new_work() {
        let entered = Arc::new(Notify::new());
        let (service, store, chat, server) =
            service_with(Some((Arc::clone(&entered), Arc::new(Notify::new())))).await;
        let other = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let first = service.run(chat, RunRequest::new("active")).unwrap();
        entered.notified().await;
        let same_chat = service.run(chat, RunRequest::new("same")).unwrap();
        let other_chat = service.run(other, RunRequest::new("other")).unwrap();
        // 等待式入口也要收到明确的未执行原因。
        let waiting = service.chat(other, RunRequest::new("sync"));
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert!(service.with_queues(|q| q.full()));
        // 另一个会话也已启动，正在等唯一的模型名额。
        assert_eq!(service.workers.len(), 2);

        service.begin_shutdown();
        service.dispatch();
        assert!(matches!(
            service.enqueue(other, RunRequest::new("late")),
            Err(RunError::Conflict(_))
        ));
        assert!(matches!(
            other_chat.resume(Default::default()),
            Err(RunError::Conflict(_))
        ));
        assert!(
            matches!(waiting.await, Err(RunError::Internal(reason)) if reason.contains("未执行"))
        );
        assert_eq!(same_chat.status(), RunStatus::Interrupted);
        assert!(same_chat.wait().await.is_err());
        let mut events = same_chat.subscribe();
        let mut kinds = Vec::new();
        while let Some(event) = events.next().await {
            kinds.push(event.unwrap().kind);
        }
        assert!(matches!(
            kinds.as_slice(),
            [
                RunEventKind::Queued,
                RunEventKind::Finished {
                    status: RunStatus::Interrupted,
                    ..
                }
            ]
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), service.shutdown())
            .await
            .unwrap();
        assert_eq!(first.status(), RunStatus::Cancelled);
        assert_eq!(other_chat.status(), RunStatus::Cancelled);
        assert!(matches!(
            other_chat.wait().await,
            Err(RunError::Conflict(_))
        ));
        assert!(service.with_queues(|q| q.idle()));
        assert!(service.workers.is_empty());
        let pending = store.runs(other, true).unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0]["status"], "cancelled");
        assert!(pending[0]["steps"].as_array().unwrap().is_empty());
        assert_eq!(pending[1]["status"], "interrupted");
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_waits_for_every_claim_racing_with_admission() {
        let (service, store, chat, server) =
            service_with(Some((Arc::new(Notify::new()), Arc::new(Notify::new())))).await;
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let submit = {
            let service = Arc::clone(&service);
            let start = Arc::clone(&start);
            tokio::spawn(async move {
                start.wait().await;
                service.run(chat, RunRequest::new("race"))
            })
        };
        start.wait().await;
        service.shutdown().await;
        // 此时即使提交方尚未返回，也不能再有未注册的队首等待启动。
        assert!(service.with_queues(|q| q.idle()));
        assert!(service.workers.is_empty());
        let result = submit.await.unwrap();
        let records = store.runs(chat, true).unwrap();
        match result {
            Err(RunError::Conflict(_)) => assert!(records.is_empty()),
            Ok(handle) => {
                assert_eq!(records.len(), 1);
                let status = match handle.status() {
                    RunStatus::Interrupted => "interrupted",
                    RunStatus::Cancelled => "cancelled",
                    unexpected => panic!("退出后仍有未收尾的任务 {unexpected:?}"),
                };
                assert_eq!(records[0]["status"], status);
            }
            Err(error) => panic!("意外的入队错误 {error}"),
        }
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn another_chat_starts_and_can_be_cancelled_while_waiting_for_the_model() {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (service, store, first_chat, server) =
            service_with(Some((Arc::clone(&entered), Arc::clone(&release)))).await;
        let second_chat = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let mut service_events = service.subscribe();

        let first = service.run(first_chat, RunRequest::new("batch-a")).unwrap();
        entered.notified().await;
        let second = service
            .run(second_chat, RunRequest::new("batch-b"))
            .unwrap();
        let mut events = second.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            assert_eq!(
                events.next().await.unwrap().unwrap().kind,
                RunEventKind::Queued
            );
            assert_eq!(
                events.next().await.unwrap().unwrap().kind,
                RunEventKind::Started
            );
        })
        .await
        .unwrap();
        assert_eq!(first.status(), RunStatus::Running);
        assert_eq!(second.status(), RunStatus::Running);
        let attached = service.attach(second_chat, second.id()).unwrap();
        assert_eq!(attached.status(), RunStatus::Running);
        service.notify_changed(second_chat, second.id());

        second.cancel().unwrap();
        release.notify_waiters();
        assert_eq!(
            first.wait().await.unwrap()["messages"][1]["content"],
            "done"
        );
        assert!(matches!(second.wait().await, Err(RunError::Conflict(_))));
        assert!(matches!(attached.wait().await, Err(RunError::Conflict(_))));

        let mut finished = std::collections::BTreeSet::new();
        let mut state_changed = false;
        while finished.len() < 2 {
            let event =
                tokio::time::timeout(std::time::Duration::from_secs(1), service_events.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            assert!(event.conversation_id == first_chat || event.conversation_id == second_chat);
            state_changed |= matches!(&event.kind, RunEventKind::StateChanged);
            if matches!(&event.kind, RunEventKind::Finished { .. }) {
                finished.insert(event.run_id);
            }
        }
        assert!(state_changed);
        assert_eq!(finished, [first.id(), second.id()].into());

        server.abort();
        service.shutdown().await;
    }

    fn delivery(action: crate::runtime::delivery::Action) -> crate::runtime::delivery::Delivery {
        use crate::runtime::delivery::*;
        Delivery {
            key: "tick:1".into(),
            destination: Destination {
                action,
                model_readable: false,
                target: Target::New {
                    title: "自动任务".into(),
                },
            },
            text: "test".into(),
            on_finish: None,
            supersede_key: None,
            expires_at: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_delivery_is_atomic_and_scoped() {
        use crate::runtime::delivery::*;
        let (service, store, _, server) = service().await;
        let port = service.sessions("test", None).unwrap();
        let before = store.list(None, None).unwrap().len();
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..12 {
            let port = port.clone();
            tasks.spawn(async move { port.deliver(delivery(Action::Notify)).unwrap() });
        }
        let mut ids = std::collections::HashSet::new();
        let mut originals = 0;
        while let Some(next) = tasks.join_next().await {
            let receipt = next.unwrap();
            ids.insert(receipt.delivery_id);
            originals += usize::from(!receipt.duplicate);
            assert!(receipt.run_id.is_none());
        }
        assert_eq!((ids.len(), originals), (1, 1));
        let id = *ids.iter().next().unwrap();
        assert!(service.sessions("other", None).unwrap().status(id).is_err());
        assert!(
            service
                .sessions("test", Some(999))
                .unwrap()
                .status(id)
                .is_err()
        );
        assert!(matches!(
            port.deliver(delivery(Action::Run)),
            Err(RunError::Conflict(_))
        ));
        assert_eq!(store.list(None, None).unwrap().len(), before + 1);
        server.abort();
        service.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queued_delivery_rechecks_access_and_failure_returns_only_notification() {
        use crate::runtime::delivery::*;
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (service, store, chat, server) =
            service_with(Some((entered.clone(), release.clone()))).await;
        let first = service.run(chat, RunRequest::new("slow")).unwrap();
        entered.notified().await;
        let port = service.sessions("test", None).unwrap();
        let mut input = delivery(Action::Run);
        // 投递到忙碌会话，确保撤权时任务仍在排队。
        input.destination.target = Target::Existing {
            conversation_id: chat,
        };
        input.on_finish = Some(Destination {
            target: Target::Existing {
                conversation_id: chat,
            },
            action: Action::Run,
            model_readable: false,
        });
        assert!(port.validate(&input).is_err());
        input.on_finish.as_mut().unwrap().action = Action::Notify;
        let r = port.deliver(input).unwrap();
        let pending = service
            .attach(r.conversation_id, r.run_id.unwrap())
            .unwrap();
        assert_eq!(pending.status(), RunStatus::Queued);
        let mut queued = vec![];
        while !service.with_queues(|q| q.full()) {
            queued.push(service.run(chat, RunRequest::new("queued")).unwrap());
        }
        let mut overflow = delivery(Action::Run);
        overflow.key = "overflow".into();
        let before = store.list(None, None).unwrap().len();
        assert!(matches!(port.deliver(overflow), Err(RunError::Full)));
        assert_eq!(store.list(None, None).unwrap().len(), before);
        for work in queued {
            work.cancel().unwrap();
        }
        store.switch_delivery("test", false).unwrap();
        release.notify_one();
        first.wait().await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(3), pending.wait())
                .await
                .unwrap()
                .is_err()
        );
        store.switch_delivery("test", true).unwrap();
        service.drain_returns().unwrap();
        service.drain_returns().unwrap();
        let inbox = store.deliveries(Some(chat), None, None).unwrap();
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0]["status"], "visible");
        assert!(inbox[0]["run"].is_null());
        assert_eq!(
            port.status(r.delivery_id).unwrap()["returned"],
            inbox[0]["id"]
        );
        server.abort();
        service.shutdown().await;
    }

    #[test]
    fn public_request_types_are_constructible_without_transport_fields() {
        let request = RunRequest::new("检查报告").request_id("request-2");
        let value = serde_json::to_value(request).unwrap();
        assert_eq!(value["message"], "检查报告");
        assert_eq!(value["request_id"], "request-2");
        assert!(value.get("agent_id").is_none());
        assert!(value["inference"].is_null());
        let _: Value = value;
    }
}
