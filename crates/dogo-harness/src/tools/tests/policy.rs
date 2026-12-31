//! 在真实快照和 SQLite 记录上核对策略、审批及其副作用。
use super::*;
use crate::config::ToolCallPolicy;
use crate::events::{ApprovalDecision, RunEventKind, RunObservation, RunStatus};
use std::sync::Mutex;
mod delegated_commands;

impl Fixture {
    fn with_rules(rules: Value) -> Self {
        let mut f = Self::new();
        f.policy(true, true);
        f.tools.policy = Arc::new(
            ToolCallPolicy::parse(&json!({"default":"allow","rules":rules}).to_string()).unwrap(),
        );
        f
    }

    fn gate(&self) -> &ApprovalGate {
        self.tools.approvals.as_deref().unwrap()
    }

    async fn pending(&self) -> Value {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(card) = self.gate().progress()
                    && card["pending"] == true
                {
                    return card;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("未出现预期审批")
    }

    fn step(&self, id: &str) -> (String, Option<String>, Option<String>) {
        self.tools
            .store
            .test_connection()
            .query_row(
                "SELECT status,detail,result FROM run_steps WHERE run_id=?1 AND call_id=?2",
                (self.run, id),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn final_model_catalog_only_restricts_real_bindings() {
    let f = Fixture::with_rules(json!([]));
    let mut snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(snapshot.router.get("write_file").is_some());
    snapshot.restrict_to(&[
        json!({"name":"read_file"}),
        json!({"name":"forged"}),
        json!({"name":"supervisor_report"}),
    ]);
    assert_eq!(snapshot.definitions().len(), 1);
    assert_eq!(snapshot.definitions()[0]["name"], "read_file");
    for name in [
        "write_file",
        "forged",
        "supervisor_report",
        "mcp__ghost__read",
    ] {
        let result = f
            .invoke(&snapshot, name, name, json!({"path":"x","content":"no"}))
            .await;
        assert!(
            result.status == ToolStatus::NotExecuted
                && result.output.contains("没有可用的已授权工具")
        );
    }
    assert!(!f.root.join("x").exists());
    assert!(f.gate().progress().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn writes_are_decided_by_argument_and_rechecked_after_approval() {
    let f = Fixture::with_rules(json!([
        {"id":"blocked","tool":"write_file","when":{"/path":"blocked"},"action":"deny"},
        {"id":"confirm","source":"builtin","tool":"write_file","when":{"/path":"review"},"action":"ask"}
    ]));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let input = |name: &str| json!({"path":name,"content":"private-text"});
    assert_eq!(
        f.invoke(&snapshot, "ok", "write_file", input("allowed"))
            .await
            .status,
        ToolStatus::Completed
    );
    assert_eq!(
        fs::read_to_string(f.root.join("allowed")).unwrap(),
        "private-text"
    );
    let blocked = f
        .invoke(&snapshot, "denied", "write_file", input("blocked"))
        .await;
    assert!(blocked.status == ToolStatus::NotExecuted && blocked.output.contains("blocked"));
    assert!(!f.root.join("blocked").exists());
    assert!(f.gate().progress().is_none());
    for (call_id, allow, revoke) in [
        ("no", false, false),
        ("revoked", true, true),
        ("yes", true, false),
    ] {
        f.policy(true, true);
        let decide = async {
            let card = f.pending().await;
            let id = card["id"].as_u64().unwrap();
            assert_eq!(card["kind"], "tool");
            assert_eq!(card["rule"], "confirm");
            assert_eq!(card["source"], "builtin");
            assert_eq!(card["tool"], "write_file");
            assert_eq!(
                serde_json::from_str::<Value>(card["arguments"].as_str().unwrap()).unwrap(),
                input("review")
            );
            let (status, detail, _) = f.step(call_id);
            assert_eq!(status, "awaiting_approval");
            assert!(!detail.unwrap().contains("private-text"));
            assert!(!f.gate().decide(id, true, "workspace"));
            assert!(!f.root.join("review").exists());
            if revoke {
                f.policy(true, false);
            }
            assert!(f.gate().decide(id, allow, "once"));
            assert!(!f.gate().decide(id, true, "once"));
        };
        let (result, ()) = tokio::join!(
            f.invoke(&snapshot, call_id, "write_file", input("review")),
            decide
        );
        let executed = allow && !revoke;
        assert_eq!(
            result.status,
            if executed {
                ToolStatus::Completed
            } else {
                ToolStatus::NotExecuted
            }
        );
        assert_eq!(f.step(call_id).0, result.status.as_str());
        assert_eq!(f.root.join("review").exists(), executed);
        assert!(f.gate().progress().is_none());
    }
    assert_eq!(
        fs::read_to_string(f.root.join("review")).unwrap(),
        "private-text"
    );
    let (status, detail, _) = f.step("yes");
    assert_eq!(status, "completed");
    let detail: Value = serde_json::from_str(&detail.unwrap()).unwrap();
    assert_eq!(detail["approval"], "manual");
    assert_eq!(detail["scope"], "once");
    assert!(detail.get("isolated").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn missing_channel_cancellation_and_invalid_arguments_fail_closed() {
    let mut f = Fixture::with_rules(json!([{"id":"confirm","action":"ask"}]));
    f.tools.approvals = None;
    let args = json!({"path":"never","content":"text"});
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let missing = f
        .invoke(&snapshot, "missing", "write_file", args.clone())
        .await;
    assert!(missing.status == ToolStatus::NotExecuted && missing.output.contains("审批通道"));
    f.tools.approvals = Some(Default::default());
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let invalid = f.invoke(&snapshot, "bad", "write_file", json!([])).await;
    assert!(invalid.status == ToolStatus::NotExecuted && invalid.output.contains("JSON"));
    let cancel = async {
        let card = f.pending().await;
        f.tools.cancel.cancel();
        card["id"].as_u64().unwrap()
    };
    let (cancelled, id) = tokio::join!(f.invoke(&snapshot, "cancel", "write_file", args), cancel);
    assert_eq!(cancelled.status, ToolStatus::NotExecuted);
    assert!(!f.gate().decide(id, true, "once"));
    assert!(f.gate().progress().is_none());
    assert!(!f.root.join("never").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn force_one_command_confirmation_even_for_directory_queries() {
    let f = Fixture::with_rules(json!([
        {"id":"pwd","tool":"run_command","when":{"/command":"pwd"},"action":"ask"},
        {"id":"others","tool":"run_command","action":"allow"}
    ]));
    let store = &f.tools.store;
    let mut policy = store.tool_policy(AGENT).unwrap();
    policy.auto_directory_queries = true;
    assert!(store.save_tool_policy(AGENT, &policy).unwrap());
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    for (text, forced) in [("pwd", true), ("printf ordinary", false)] {
        let decide = async {
            let card = f.pending().await;
            let id = card["id"].as_u64().unwrap();
            assert_eq!(card["kind"], "command");
            assert_eq!(card["command"], text);
            assert_eq!(card["once"], forced);
            if forced {
                assert!(!f.gate().decide(id, true, "task"));
            }
            assert!(f.gate().decide(id, true, "once"));
        };
        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                f.invoke(&snapshot, text, "run_command", json!({"command":text})),
                decide
            )
        })
        .await
        .expect("同一命令要求了两次审批");
        assert!(
            outcome.status == ToolStatus::Completed,
            "{}",
            outcome.output
        );
        let detail: Value = serde_json::from_str(&f.step(text).1.unwrap()).unwrap();
        assert_eq!(detail["approval"], "manual");
        assert_eq!(detail["scope"], "once");
        assert_eq!(
            detail["policy"]["action"],
            if forced { "ask" } else { "allow" }
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn tool_events_report_real_approvals_and_failures() {
    use dogo_agent::{Event, EventSink};
    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);
    impl EventSink for Events {
        fn emit(&self, event: Event<'_>) {
            self.0.lock().unwrap().push(match event {
                Event::ToolStarted(call) => format!("start {}", call.call_id),
                Event::ToolProgress { call_id, .. } => format!("approval {call_id}"),
                Event::ToolFinished(output) => {
                    format!("{} {}", output.status.as_str(), output.call_id)
                }
                _ => panic!("工具执行器不应上报其他事件"),
            });
        }
    }
    let f = Fixture::with_rules(json!([{"id":"confirm","tool":"write_file","action":"ask"}]));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    fs::write(f.root.join("visible.txt"), "ordinary output").unwrap();
    assert!(f.tools.store.open_checkpoint(f.run, "test", 0).unwrap());
    let calls = [
        request("bad", "read_file", json!({"path":false})),
        request("missing", "read_file", json!({"path":"missing"})),
        request(
            "declined",
            "write_file",
            json!({"path":"never","content":"text"}),
        ),
        request("read", "read_file", json!({"path":"visible.txt"})),
    ];
    let events = Events::default();
    let decline = async {
        let id = f.pending().await["id"].as_u64().unwrap();
        assert!(f.gate().decide(id, false, "once"));
    };
    let (result, ()) = tokio::join!(
        f.tools.call_batch(f.run, &calls, &snapshot, &events),
        decline
    );
    let results = result.unwrap();
    assert_eq!(
        events.0.into_inner().unwrap(),
        [
            "start bad",
            "not_executed bad",
            "start missing",
            "failed missing",
            "start declined",
            "approval declined",
            "not_executed declined",
            "start read",
            "completed read",
        ]
    );
    for (call, result) in calls.iter().zip(results) {
        assert_eq!(result.output.call_id, call.call_id);
        assert_eq!(f.step(&call.call_id).0, result.output.status.as_str());
        let restored: String = f.tools.store.test_connection().query_row(
            "SELECT output FROM step_outputs o JOIN run_steps s ON s.id=o.step_id WHERE s.run_id=?1 AND s.call_id=?2",
            (f.run,&call.call_id),|row| row.get(0),
        ).unwrap();
        assert_eq!(restored, result.output.model_output());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn fatal_step_write_drops_outstanding_approval_and_preserves_sqlite_error() {
    let f = Fixture::with_rules(json!([{"id":"confirm","tool":"read_file","action":"ask"}]));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools
        .store
        .test_connection()
        .execute_batch(
            "CREATE TRIGGER reject_step BEFORE INSERT ON run_steps WHEN new.call_id='fatal'
         BEGIN SELECT RAISE(ABORT, 'step failure'); END",
        )
        .unwrap();
    let calls = ["waiting", "fatal"].map(|id| request(id, "read_file", json!({"path":"file.txt"})));
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        f.tools.call_batch(f.run, &calls, &snapshot, &()),
    )
    .await
    .expect("记录失败后仍在等待其他审批");
    let Err(error) = result else {
        panic!("数据库错误不应交给模型重试")
    };
    assert!(error.is::<rusqlite::Error>());
    assert_eq!(f.step("waiting").0, "awaiting_approval");
    assert!(f.gate().progress().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn approval_events_publish_the_card_and_final_decision() {
    let mut f = Fixture::with_rules(json!([
        {"id":"confirm","source":"builtin","tool":"write_file","when":{"/path":"review"},"action":"ask"}
    ]));
    let observation = RunObservation::new(1, f.run, None);
    f.tools.approvals = Some(Arc::new(ApprovalGate::observed(observation.observer())));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let decide = async {
        let card = f.pending().await;
        let id = card["id"].as_u64().unwrap();
        assert!(f.gate().decide(id, true, "once"));
    };
    let (result, ()) = tokio::join!(
        f.invoke(
            &snapshot,
            "approved",
            "write_file",
            json!({"path":"review","content":"checked"})
        ),
        decide
    );
    assert_eq!(result.status, ToolStatus::Completed);
    observation.finish(RunStatus::Succeeded, Ok(Value::Null));

    let mut events = observation.subscribe();
    let mut kinds = Vec::new();
    while let Some(event) = events.next().await {
        kinds.push(event.unwrap().kind);
    }
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        RunEventKind::ApprovalRequested { card, .. } if card["pending"] == true
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        RunEventKind::ApprovalResolved {
            decision: ApprovalDecision::Approved { scope },
            ..
        } if scope == "once"
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_modes_limit_tools_and_preserve_explicit_policy() {
    let mut f = Fixture::with_rules(json!([
        {"id":"block","tool":"run_command","when":{"/command":"echo denied"},"action":"deny"},
        {"id":"forced","tool":"run_command","when":{"/command":"echo forced"},"action":"ask"}
    ]));
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::ReadOnly)));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(snapshot.source().is_some());
    assert!(
        !snapshot.can_write()
            && !snapshot.can_run_command()
            && !snapshot.background
            && !snapshot
                .definitions()
                .iter()
                .any(|d| d["name"] == "memory_update")
    );
    let write = json!({"path":"test.txt","content":"hello"});
    assert_eq!(
        f.invoke(&snapshot, "readonly", "write_file", write.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );

    for (mode, name, args) in [
        (PermissionMode::Manual, "write_file", write),
        (
            PermissionMode::Manual,
            "run_command",
            json!({"command":"pwd"}),
        ),
        (
            PermissionMode::Workspace,
            "delete_file",
            json!({"path":"test.txt"}),
        ),
        (
            PermissionMode::Workspace,
            "run_command",
            json!({"command":"cat ../outside","host_access":true}),
        ),
        (
            PermissionMode::Full,
            "run_command",
            json!({"command":"echo forced"}),
        ),
    ] {
        f.tools
            .set_permission_mode(Some(LivePermissionMode::new(mode)));
        let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
        let reject = async {
            let card = f.pending().await;
            assert!(f.gate().decide(card["id"].as_u64().unwrap(), false, "once"));
        };
        let id = format!("{mode:?}-{name}");
        let (outcome, ()) = tokio::join!(f.invoke(&snapshot, &id, name, args), reject);
        assert_eq!(outcome.status, ToolStatus::NotExecuted);
    }
    assert!(!f.root.join("test.txt").exists());
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert_eq!(
        f.invoke(
            &snapshot,
            "deny",
            "run_command",
            json!({"command":"echo denied"})
        )
        .await
        .status,
        ToolStatus::NotExecuted
    );
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_modes_execute_local_commands_with_expected_isolation() {
    let mut f = Fixture::with_rules(json!([]));
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Full)));
    let full = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let reply = tokio::time::timeout(
        Duration::from_secs(5),
        f.invoke(
            &full,
            "redundant",
            "run_command",
            json!({"command":"printf host-ok","host_access":true}),
        ),
    )
    .await
    .unwrap();
    assert_eq!(reply.status, ToolStatus::Completed, "{}", reply.output);
    let detail: Value = serde_json::from_str(&f.step("redundant").1.unwrap()).unwrap();
    assert_eq!(detail["scope"], "full");
    assert_eq!(detail["approval"], "automatic");
    for (mode, command, scope, isolated) in [
        (
            PermissionMode::Workspace,
            "printf ok > test.txt; cat test.txt | grep ok",
            "trusted_workspace",
            true,
        ),
        (PermissionMode::Full, "printf ok", "full", false),
    ] {
        f.tools
            .set_permission_mode(Some(LivePermissionMode::new(mode)));
        let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            f.invoke(&snapshot, scope, "run_command", json!({"command":command})),
        )
        .await
        .unwrap();
        assert_eq!(outcome.status, ToolStatus::Completed, "{}", outcome.output);
        let detail: Value = serde_json::from_str(&f.step(scope).1.unwrap()).unwrap();
        assert_eq!(detail["scope"], scope);
        assert_eq!(detail["isolated"], isolated);
        assert_eq!(detail["approval"], "automatic");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_host_access_requires_fresh_one_time_consent() {
    let mut f = Fixture::with_rules(json!([]));
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Workspace)));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    for (id, allow) in [("first", true), ("second", false)] {
        let decide = async {
            let card = f.pending().await;
            assert_eq!(card["isolated"], false);
            assert_eq!(card["once"], true);
            let key = card["id"].as_u64().unwrap();
            assert!(!f.gate().decide(key, true, "workspace"));
            assert!(f.gate().decide(key, allow, "once"));
        };
        let args = json!({"command":"pwd","host_access":true});
        let (outcome, ()) = tokio::join!(f.invoke(&snapshot, id, "run_command", args), decide);
        assert_eq!(
            outcome.status,
            if allow {
                ToolStatus::Completed
            } else {
                ToolStatus::NotExecuted
            }
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_sandbox_failure_does_not_replay_or_prompt() {
    let mut f = Fixture::with_rules(json!([]));
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Workspace)));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let args = json!({"command":"printf x >> count; cat /etc/hosts"});
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        f.invoke(&snapshot, "outside", "run_command", args),
    )
    .await
    .unwrap();
    assert_eq!(outcome.status, ToolStatus::Failed);
    assert_eq!(fs::read_to_string(f.root.join("count")).unwrap(), "x");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_permission_mode_takes_effect_on_the_next_snapshot() {
    let mut f = Fixture::with_rules(json!([]));
    let live = LivePermissionMode::new(PermissionMode::ReadOnly);
    f.tools.set_permission_mode(Some(live.clone()));

    // 快照按步重建，所以切换后下一步立刻按新模式取能力。
    let read_only = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(!read_only.can_run_command() && !read_only.can_write());
    live.set(PermissionMode::Workspace);
    assert_eq!(f.tools.permission_mode(), Some(PermissionMode::Workspace));
    let trusted = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(trusted.workspace_trust && trusted.can_run_command());
    live.set(PermissionMode::ReadOnly);
    let blocked = f
        .invoke(
            &trusted,
            "stale",
            "write_file",
            json!({"path":"stale.txt","content":"blocked"}),
        )
        .await;
    assert_eq!(blocked.status, ToolStatus::NotExecuted);
    assert!(!f.root.join("stale.txt").exists());

    // 同一信号被多个回合共享时，切换只影响持有它的回合。
    let other = LivePermissionMode::new(PermissionMode::Manual);
    assert_eq!(other.current(), Some(PermissionMode::Manual));

    // 手动审批下写入会等待确认；切到完全放行后同类写入不再询问。
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Manual)));
    let manual = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let write = json!({"path":"switch.txt","content":"hello"});
    let (outcome, ()) = tokio::join!(
        f.invoke(&manual, "manual", "write_file", write.clone()),
        async {
            let card = f.pending().await;
            assert!(f.gate().decide(card["id"].as_u64().unwrap(), true, "once"));
        }
    );
    assert_eq!(outcome.status, ToolStatus::Completed);

    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Full)));
    let full = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let write = json!({"path":"switch-full.txt","content":"hello"});
    assert_eq!(
        f.invoke(&full, "full", "write_file", write).await.status,
        ToolStatus::Completed
    );
    assert!(f.root.join("switch-full.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn supervisor_limit_intersects_live_user_permissions_and_frozen_snapshot() {
    use PermissionMode::{Full, Manual, ReadOnly, Workspace};
    let mut f = Fixture::with_rules(json!([]));
    let live = LivePermissionMode::new(Full);
    f.tools.set_permission_mode(Some(live.clone()));
    for main in [Full, Manual, Workspace, ReadOnly] {
        live.set(main);
        for limit in [Full, Manual, Workspace, ReadOnly] {
            f.tools.set_limit(Some(limit));
            assert_eq!(f.tools.permission_mode(), Some(main.min(limit)));
            assert_eq!(live.current(), Some(main));
        }
        f.tools.set_limit(None);
        assert_eq!(f.tools.permission_mode(), Some(main));
    }

    live.set(Full);
    let old = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools.set_limit(Some(ReadOnly));
    assert_eq!(live.current(), Some(Full));
    let narrowed = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(!narrowed.can_write() && !narrowed.can_run_command());
    let data = json!({"path":"limit.txt", "content":"forbidden"});
    let result = f
        .invoke(&old, "stale-write", "write_file", data.clone())
        .await;
    assert_eq!(result.status, ToolStatus::NotExecuted);

    // 放宽调度限制之后也必须重新生成工具快照，旧的手动模式不能变成自动写入。
    f.tools.set_limit(Some(Manual));
    let manual = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools.set_limit(None);
    let (result, ()) = tokio::join!(f.invoke(&manual, "old-manual", "write_file", data), async {
        let card = f.pending().await;
        assert_eq!(card["rule"], "手动审批");
        assert!(f.gate().decide(card["id"].as_u64().unwrap(), false, "once"));
    });
    assert_eq!(result.status, ToolStatus::NotExecuted);
    assert!(!f.root.join("limit.txt").exists());

    f.tools.set_permission_mode(None);
    for limit in [Workspace, Full] {
        f.tools.set_limit(Some(limit));
        assert_eq!(f.tools.permission_mode(), None);
    }
    f.tools.set_limit(Some(ReadOnly));
    assert_eq!(f.tools.permission_mode(), Some(ReadOnly));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revocation_while_approving_blocks_file_command_background_and_window() {
    let mut f = Fixture::with_rules(json!([]));
    let mut policy = f.tools.store.tool_policy(AGENT).unwrap();
    policy.computer_use = true;
    assert!(f.tools.store.save_tool_policy(AGENT, &policy).unwrap());
    let live = LivePermissionMode::new(PermissionMode::Full);
    f.tools.set_permission_mode(Some(live.clone()));
    f.tools.set_limit(Some(PermissionMode::Manual));
    for (name, args) in [
        ("write_file", json!({"path":"denied", "content":"x"})),
        ("run_command", json!({"command":"touch denied"})),
        ("start_service", json!({"command":"touch denied"})),
        ("computer_call", json!({"name":"click","arguments":{}})),
    ] {
        live.set(PermissionMode::Full);
        let mut snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
        snapshot.add_window_tools(true).unwrap();
        let (outcome, ()) = tokio::join!(f.invoke(&snapshot, name, name, args), async {
            let card = f.pending().await;
            assert_eq!(card["rule"], "手动审批");
            assert_eq!(card["once"], true);
            live.set(PermissionMode::ReadOnly);
            assert!(f.gate().decide(card["id"].as_u64().unwrap(), true, "once"));
        });
        assert_eq!(outcome.status, ToolStatus::NotExecuted, "{name}");
        assert!(f.gate().window.waiting().is_none());
        assert!(f.gate().progress().is_none());
    }
    assert!(!f.root.join("denied").exists());
    let mut read_only = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(!read_only.computer_use && !read_only.background && !read_only.has_mcp_tools());
    read_only.add_window_tools(true).unwrap();
    read_only.add_window_tools(false).unwrap();
    for name in computer::DRIVER.iter().chain(computer::NAMES) {
        assert!(!read_only.exposes(name), "{name}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_writes_and_background_require_explicit_approval() {
    let mut f = Fixture::with_rules(json!([]));
    let mut policy = f.tools.store.tool_policy(AGENT).unwrap();
    policy.computer_use = true;
    assert!(f.tools.store.save_tool_policy(AGENT, &policy).unwrap());
    let live = LivePermissionMode::new(PermissionMode::Workspace);
    f.tools.set_permission_mode(Some(live.clone()));
    for (id, method, args) in [
        ("desktop-write", "type_text", json!({"text":"example"})),
        ("desktop-unknown", "unknown", json!({})),
        (
            "desktop-save",
            "get_window_state",
            json!({"screenshot_out_file":"example"}),
        ),
    ] {
        let mut snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
        snapshot.add_window_tools(true).unwrap();
        let (outcome, ()) = tokio::join!(
            f.invoke(
                &snapshot,
                id,
                "computer_call",
                json!({"name":method,"arguments":args})
            ),
            async {
                let card = f.pending().await;
                assert_eq!(card["rule"], "桌面操作");
                assert_eq!(card["once"], true);
                assert!(f.gate().decide(card["id"].as_u64().unwrap(), false, "once"));
            }
        );
        assert_eq!(outcome.status, ToolStatus::NotExecuted);
        assert!(f.gate().window.waiting().is_none());
    }
    live.set(PermissionMode::Full);
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let (outcome, ()) = tokio::join!(
        f.invoke(
            &snapshot,
            "bg",
            "start_service",
            json!({"command":"touch denied"})
        ),
        async {
            let card = f.pending().await;
            assert_eq!(card["background"], true);
            assert_eq!(card["once"], true);
            assert!(
                !f.gate()
                    .decide(card["id"].as_u64().unwrap(), true, "session")
            );
            assert!(f.gate().decide(card["id"].as_u64().unwrap(), false, "once"));
        }
    );
    assert_eq!(outcome.status, ToolStatus::NotExecuted);
    assert!(!f.root.join("denied").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn group_skill_dependencies_are_rechecked_after_approval() {
    let f = Fixture::with_rules(json!([{"id":"approve","tool":"load_skill","action":"ask"}]));
    for (id, body) in [
        ("dependency", "# protected"),
        ("task", "---\nrequires: dependency\n---\n# task"),
    ] {
        let root = f.root.join(".agents/skills").join(id);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("SKILL.md"), body).unwrap();
    }
    let mut offered = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools.remember_catalog(&offered);
    offered.select_groups(
        Some(&["load_skill".to_owned()].into()),
        Some(&["task".to_owned(), "dependency".to_owned()].into()),
    );
    let revoke = async {
        let card = f.pending().await;
        let mut agent = f.tools.store.agent(AGENT).unwrap();
        agent.settings.preferences.skill_mode = crate::agent::SkillMode::Selected;
        agent.settings.preferences.skills.insert("task".to_owned());
        f.tools
            .store
            .update_agent(AGENT, agent.revision, &agent.settings)
            .unwrap()
            .unwrap();
        assert!(f.gate().decide(card["id"].as_u64().unwrap(), true, "once"));
    };
    let (result, ()) = tokio::join!(
        f.invoke(
            &offered,
            "after-revoke",
            "load_skill",
            json!({"name":"task"})
        ),
        revoke
    );
    assert_eq!(result.status, ToolStatus::NotExecuted);
    assert!(!result.output.contains("protected"));
    let catalog = f.tools.catalog(None).await.unwrap();
    assert!(!catalog.tools.contains_key("load_skill"));
    assert!(!catalog.skills.contains_key("dependency"));
    assert!(!catalog.dependencies.contains_key("task"));
}
