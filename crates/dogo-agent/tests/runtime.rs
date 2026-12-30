//! 以最小宿主验证调用顺序。每次推理借用唯一的名额，执行工具时必须已经释放。
use dogo_agent::{
    Checkpoint, Event, EventSink, Finish, FinishReason, MessageHistory, Prepared, Runtime,
    ToolCall, ToolOutput, ToolStatus, run, run_with_events,
};
use dogo_ai::{Completion, IncompleteReply, Message, Model, ModelInput, Result};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

struct Request {
    busy: Arc<AtomicBool>,
    items: Vec<Message>,
    prior_output: bool,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Relaxed);
    }
}

impl Model for Request {
    async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
        assert!(self.busy.load(Ordering::Relaxed));
        if let Some(stream) = input.partial {
            assert_eq!(stream.has_output(), self.prior_output);
            stream.push("更新");
            assert!(stream.has_output());
        }
        Ok(Completion::new(self.items.clone(), &Value::Null))
    }
}

#[derive(Default)]
struct Host {
    pending: VecDeque<Vec<Message>>,
    results: Vec<ToolOutput>,
    busy: Arc<AtomicBool>,
    log: Vec<&'static str>,
    reject: Option<dogo_agent::Error>,
    reject_checkpoint: Option<Checkpoint>,
    partial: Option<Mutex<String>>,
}

impl Runtime for Host {
    type Model = Request;
    type State = usize;

    async fn prepare<'a>(
        &'a mut self,
        number: usize,
        history: &'a MessageHistory,
    ) -> Result<Prepared<'a, Request, usize>> {
        self.log.push("prepare");
        let items = self.pending.pop_front().expect("意外的重试");
        assert!(!self.busy.swap(true, Ordering::Relaxed));
        Ok(Prepared {
            model: Request {
                busy: self.busy.clone(),
                prior_output: self
                    .partial
                    .as_ref()
                    .is_some_and(|s| !s.lock().unwrap().is_empty()),
                items,
            },
            input: ModelInput {
                input: history.messages().into(),
                partial: self.partial.as_ref().map(|s| s as &dyn dogo_ai::TextSink),
                ..Default::default()
            },
            state: number,
        })
    }

    fn record_completion(&mut self, _: &usize, _: &Completion) -> Result<()> {
        assert!(!self.busy.load(Ordering::Relaxed));
        self.log.push("meter");
        self.reject.take().map_or(Ok(()), Err)
    }

    fn finish_inference(&mut self, _: &usize, error: Option<&dogo_agent::Error>) -> Result<()> {
        assert!(!self.busy.load(Ordering::Relaxed));
        self.log.push(if error.is_some() { "failed" } else { "ok" });
        Ok(())
    }

    fn checkpoint(&mut self, stage: Checkpoint, history: &MessageHistory) -> Result<()> {
        match stage {
            Checkpoint::BeforeTools => {
                assert_eq!(history.messages().last().unwrap()["type"], "function_call");
                self.log.push("before");
            }
            Checkpoint::AfterStep => {
                assert_ne!(history.messages().last().unwrap()["type"], "function_call");
                self.log.push("continue");
            }
        }
        if self.reject_checkpoint == Some(stage) {
            return Err("保存失败".into());
        }
        Ok(())
    }

    async fn execute(
        &mut self,
        step: &usize,
        _: &[ToolCall],
        _: &dyn EventSink,
    ) -> Result<Vec<ToolOutput>> {
        assert_eq!(*step, 1);
        assert!(!self.busy.load(Ordering::Relaxed));
        self.log.push("execute");
        Ok(std::mem::take(&mut self.results))
    }

    fn recover(&mut self, _: &usize, _: &IncompleteReply) -> Option<String> {
        Some("retry".into())
    }

    fn finish(&mut self, _: &usize, answer: String) -> Result<Finish> {
        Ok(if answer == "draft" {
            Finish::Revise("revise".into())
        } else {
            Finish::Accept(answer)
        })
    }
}

fn answer(text: &str) -> Vec<Message> {
    vec![json!({"type":"message","role":"assistant","content":text})]
}

fn batch(results: &[&str]) -> Host {
    let calls = ["a", "b"]
        .map(|id| json!({"type":"function_call","call_id":id,"name":"read","arguments":"{}"}));
    Host {
        pending: VecDeque::from([calls.to_vec(), answer("done")]),
        results: results
            .iter()
            .map(|id| ToolOutput {
                call_id: id.to_string(),
                status: ToolStatus::Completed,
                output: format!("result-{id}"),
            })
            .collect(),
        ..Default::default()
    }
}

#[tokio::test]
async fn request_lease_and_checkpoint_order_and_shuffled_results() {
    let mut host = batch(&["b", "a"]);
    let mut history = MessageHistory::default();
    assert_eq!(run(&mut host, &mut history).await.unwrap(), "done");
    assert_eq!(history.messages()[2]["output"], "result-a");
    assert_eq!(history.messages()[3]["output"], "result-b");
    assert_eq!(
        host.log,
        [
            "prepare", "meter", "ok", "before", "execute", "continue", "prepare", "meter", "ok"
        ]
    );
}

#[tokio::test]
async fn foreign_roles_are_rejected_before_tools_or_history_commit() {
    for item in [
        json!({"type":"message","role":"user","content":"来自模型"}),
        json!({"role":"system","content":"系统指令"}),
        json!({"type":"reasoning","role":"developer"}),
        json!({"type":"function_call_output","call_id":"a","output":"工具回执"}),
    ] {
        for with_tools in [true, false] {
            let mut host = batch(&["a", "b"]);
            if !with_tools {
                host.pending.pop_front();
            }
            host.pending[0].insert(0, item.clone());
            let mut history = MessageHistory::default();
            history.add_user("原始问题");
            assert!(run(&mut host, &mut history).await.is_err());
            assert_eq!(history.messages().len(), 1);
            assert_eq!(history.messages()[0]["content"], "原始问题");
            assert_eq!(host.log, ["prepare", "meter", "failed"]);
        }
    }
}

#[tokio::test]
async fn assistant_messages_and_reasoning_survive_a_tool_batch() {
    let mut host = batch(&["a", "b"]);
    let items = [
        json!({"type":"reasoning","summary":[]}),
        json!({"type":"message","role":"assistant","content":"准备读取","dogo_reasoning":"r","dogo_model":"route"}),
    ];
    host.pending[0].splice(0..0, items.clone());
    let mut history = MessageHistory::default();
    assert_eq!(run(&mut host, &mut history).await.unwrap(), "done");
    assert_eq!(history.messages()[..items.len()], items);
}

#[tokio::test]
async fn model_cannot_set_host_history_markers() {
    let mut host = batch(&["a", "b"]);
    host.pending[0][0]["dogo_images"] = json!(["private"]);
    host.pending[0][0]["dogo_steer"] = json!(1);
    host.pending[0][0]["arguments"] = json!(r#"{"dogo_images":["tool data"]}"#);
    host.pending[1][0]["dogo_submission"] = json!(true);
    let mut history = MessageHistory::default();
    assert_eq!(run(&mut host, &mut history).await.unwrap(), "done");
    let messages = history.messages();
    assert!(messages[0].get("dogo_images").is_none());
    assert!(messages[0].get("dogo_steer").is_none());
    assert_eq!(messages[0]["arguments"], r#"{"dogo_images":["tool data"]}"#);
    assert!(messages.last().unwrap().get("dogo_submission").is_none());
}

#[tokio::test]
async fn failed_checkpoint_stops_without_repeating_or_losing_paired_calls() {
    for (stage, kept, last) in [
        (Checkpoint::BeforeTools, 0, "before"),
        (Checkpoint::AfterStep, 4, "continue"),
    ] {
        let mut host = batch(&["a", "b"]);
        host.reject_checkpoint = Some(stage);
        let mut history = MessageHistory::default();
        assert_eq!(
            run(&mut host, &mut history).await.unwrap_err().to_string(),
            "保存失败"
        );
        assert_eq!(history.messages().len(), kept);
        assert_eq!(host.log.last(), Some(&last));
        assert_eq!(host.pending.len(), 1);
    }
}

#[tokio::test]
async fn host_text_sink_still_receives_deltas() {
    let mut host = Host {
        pending: VecDeque::from([answer("done")]),
        partial: Some(Mutex::new("已有".to_string())),
        ..Default::default()
    };
    run(&mut host, &mut MessageHistory::default())
        .await
        .unwrap();
    assert_eq!(host.partial.unwrap().into_inner().unwrap(), "已有更新");
}

#[tokio::test]
async fn bad_result_ids_roll_back_the_entire_pending_batch() {
    for ids in [
        vec!["a"],
        vec!["a", "a"],
        vec!["a", "c"],
        vec!["a", "b", "c"],
    ] {
        let mut host = batch(&ids);
        let mut history = MessageHistory::default();
        history.add_user("go");
        assert!(run(&mut host, &mut history).await.is_err());
        assert_eq!(history.messages().len(), 1);
        assert_eq!(host.log.last(), Some(&"execute"));
    }
}

#[tokio::test]
async fn usage_write_failure_is_observed_and_stops_before_tools() {
    struct Observer(Mutex<Vec<String>>);
    impl EventSink for Observer {
        fn emit(&self, event: Event<'_>) {
            let note = match event {
                Event::Completion(_) => "reply".into(),
                Event::InferenceFinished { error: Some(e) } => e.to_string(),
                Event::AgentFinished {
                    reason: FinishReason::Failed,
                } => "failed".into(),
                _ => return,
            };
            self.0.lock().unwrap().push(note);
        }
    }

    let mut host = batch(&["a", "b"]);
    host.reject = Some(std::io::Error::other("用量写入失败").into());
    let mut history = MessageHistory::default();
    let observer = Observer(Mutex::default());
    let error = run_with_events(&mut host, &mut history, &observer)
        .await
        .unwrap_err();
    assert!(error.is::<std::io::Error>());
    assert_eq!(
        observer.0.into_inner().unwrap(),
        ["reply", "用量写入失败", "failed"]
    );
    assert_eq!(host.log, ["prepare", "meter", "failed"]);
    assert!(history.messages().is_empty());
}

#[tokio::test]
async fn host_denial_precedes_checkpoint_and_execution() {
    let mut host = batch(&["a", "b"]);
    host.reject = Some("工具授权已撤销".into());
    let mut history = MessageHistory::default();
    assert_eq!(
        run(&mut host, &mut history).await.unwrap_err().to_string(),
        "工具授权已撤销"
    );
    assert!(history.messages().is_empty());
    assert_eq!(host.log, ["prepare", "meter", "failed"]);

    // 只有模型产生的空答才可触发 recover。宿主自身的错误必须停止本轮。
    let mut host = batch(&["a", "b"]);
    host.reject = Some(IncompleteReply::Empty.into());
    assert!(
        run(&mut host, &mut history)
            .await
            .unwrap_err()
            .is::<IncompleteReply>()
    );
    assert!(history.messages().is_empty());
    assert_eq!(host.log, ["prepare", "meter", "failed"]);
}

#[tokio::test]
async fn incomplete_and_revised_responses_continue_until_accepted() {
    let mut host = Host {
        pending: VecDeque::from([vec![], answer("draft"), answer("final")]),
        ..Default::default()
    };
    let mut history = MessageHistory::default();
    assert_eq!(run(&mut host, &mut history).await.unwrap(), "final");
    assert_eq!(history.messages()[0]["content"], "retry");
    assert_eq!(history.messages()[1]["content"], "draft");
    assert_eq!(history.messages()[2]["content"], "revise");
    assert!(host.pending.is_empty());
}
