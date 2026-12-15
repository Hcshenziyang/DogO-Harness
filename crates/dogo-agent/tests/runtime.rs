//! 以最小宿主验证调用顺序。每次推理借用唯一的名额，执行工具时必须已经释放。
use dogo_agent::{Event, Finish, MessageHistory, Prepared, Runtime, ToolCall, ToolOutput, run};
use dogo_ai::{Completion, IncompleteReply, Message, Model, ModelInput, Result};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Request {
    busy: Arc<AtomicBool>,
    items: Vec<Message>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.busy.store(false, Ordering::Relaxed);
    }
}

impl Model for Request {
    async fn complete(&self, _: ModelInput<'_>) -> Result<Completion> {
        assert!(self.busy.load(Ordering::Relaxed));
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
                items,
            },
            input: ModelInput {
                input: history.messages().into(),
                ..Default::default()
            },
            state: number,
        })
    }

    fn event(&mut self, _: &usize, event: Event<'_>) -> Result<()> {
        assert!(!self.busy.load(Ordering::Relaxed));
        match event {
            Event::Completion(_) => {
                self.log.push("meter");
                if let Some(reason) = self.reject.take() {
                    return Err(reason);
                }
            }
            Event::InferenceFinished(err) => {
                self.log.push(if err.is_some() { "failed" } else { "ok" })
            }
            Event::BeforeTools(history, calls) => {
                assert_eq!(
                    history.messages().last().unwrap()["call_id"],
                    calls.last().unwrap().call_id
                );
                self.log.push("before");
            }
            Event::Continue(_) => self.log.push("continue"),
        }
        Ok(())
    }

    async fn execute(&mut self, step: &usize, _: &[ToolCall]) -> Result<Vec<ToolOutput>> {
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
    assert_eq!(run(&mut host, &mut history, 2).await.unwrap(), "done");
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
        assert!(run(&mut host, &mut history, 2).await.is_err());
        assert_eq!(history.messages().len(), 1);
        assert_eq!(host.log.last(), Some(&"execute"));
    }
}

#[tokio::test]
async fn host_denial_precedes_checkpoint_and_execution() {
    let mut host = batch(&["a", "b"]);
    host.reject = Some("预算超限".into());
    let mut history = MessageHistory::default();
    assert_eq!(
        run(&mut host, &mut history, 2)
            .await
            .unwrap_err()
            .to_string(),
        "预算超限"
    );
    assert!(history.messages().is_empty());
    assert_eq!(host.log, ["prepare", "meter", "failed"]);

    // 只有模型产生的空答才可触发 recover。宿主自身的错误必须停止本轮。
    let mut host = batch(&["a", "b"]);
    host.reject = Some(IncompleteReply::Empty.into());
    assert!(
        run(&mut host, &mut history, 2)
            .await
            .unwrap_err()
            .is::<IncompleteReply>()
    );
    assert!(history.messages().is_empty());
    assert_eq!(host.log, ["prepare", "meter", "failed"]);
}

#[tokio::test]
async fn incomplete_and_revised_responses_share_the_step_limit() {
    for limit in [2, 3] {
        let mut host = Host {
            pending: VecDeque::from([vec![], answer("draft"), answer("final")]),
            ..Default::default()
        };
        let mut history = MessageHistory::default();
        let result = run(&mut host, &mut history, limit).await;
        assert_eq!(history.messages()[0]["content"], "retry");
        assert_eq!(history.messages()[1]["content"], "draft");
        assert_eq!(history.messages()[2]["content"], "revise");
        if limit == 2 {
            assert!(result.is_err());
            assert_eq!(host.pending.len(), 1);
        } else {
            assert_eq!(result.unwrap(), "final");
        }
    }
}
