//! 只经由公共接口运行，不引入宿主或 HTTP。
use dogo_agent::{Agent, MessageHistory, Tool};
use dogo_ai::{Completion, Message, Model, ModelInput, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct Fixed(Vec<Message>);

impl Model for Fixed {
    async fn complete(&self, _: ModelInput<'_>) -> Result<Completion> {
        Ok(Completion::new(self.0.clone(), &Value::Null))
    }
}

fn call(id: &str, name: &str, args: Value) -> Message {
    json!({"type":"function_call", "name":name, "arguments":args.to_string(), "call_id":id})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    n: u32,
}

fn counter(hits: Arc<AtomicUsize>) -> Tool {
    Tool::new(
        "count",
        "计数",
        json!({"type":"object", "properties":{"n":{"type":"integer"}}}),
        move |args: Args| {
            // 故意在创建 Future 时就计数，检查预检期间不会调用处理函数。
            hits.fetch_add(1, Ordering::Relaxed);
            async move { Ok(args.n.to_string()) }
        },
    )
}

#[tokio::test]
async fn rejects_the_whole_batch_before_invoking_any_handler() {
    let hits = Arc::new(AtomicUsize::new(0));
    let first = call("a", "count", json!({"n":1}));
    let mut unfinished = call("b", "count", json!({"n":2}));
    unfinished["status"] = json!("in_progress");
    for invalid in [
        call("b", "missing", json!({"n":2})),
        call("b", "count", json!({"n":"2"})),
        call("b", "count", json!([2])),
        call("b", "count", json!({"n":2, "oops":1})),
        call("", "count", json!({"n":2})),
        first.clone(),
        unfinished,
    ] {
        let model = Fixed(vec![first.clone(), invalid.clone()]);
        let mut agent = Agent::new(&model, "test", vec![counter(hits.clone())]).unwrap();
        let mut history = MessageHistory::default();
        assert!(agent.run(&mut history, "go").await.is_err(), "{invalid}");
        assert_eq!(history.messages().len(), 1);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
    }
    assert!(
        Agent::new(
            &Fixed(vec![]),
            "test",
            vec![counter(hits.clone()), counter(hits)]
        )
        .is_err()
    );
}

#[tokio::test]
async fn long_turn_keeps_each_tool_result_until_the_model_answers() {
    struct CountingModel;
    impl Model for CountingModel {
        async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
            let n = input
                .input
                .iter()
                .filter(|m| m["type"] == "function_call_output")
                .count();
            let item = if n < 70 {
                call(&n.to_string(), "count", json!({"n":n}))
            } else {
                json!({"type":"message", "role":"assistant", "content":"done"})
            };
            Ok(Completion::new(vec![item], &Value::Null))
        }
    }

    let hits = Arc::new(AtomicUsize::new(0));
    let mut agent = Agent::new(&CountingModel, "test", vec![counter(hits.clone())]).unwrap();
    let mut history = MessageHistory::default();
    assert_eq!(agent.run(&mut history, "go").await.unwrap(), "done");
    assert_eq!(hits.load(Ordering::Relaxed), 70);
    assert_eq!(history.messages().len(), 142);
    assert_eq!(history.messages()[140]["output"], "69");
}

#[tokio::test]
async fn cancellation_removes_pending_calls_but_keeps_earlier_exchanges() {
    let model = Fixed(vec![call("a", "wait", json!({}))]);
    let tool = Tool::new("wait", "等待", json!({"type":"object"}), |_: Value| {
        std::future::pending()
    });
    let mut agent = Agent::new(&model, "test", vec![tool]).unwrap();
    let mut history = MessageHistory::default();
    history.add_user("prior");
    {
        let mut turn = std::pin::pin!(agent.run(&mut history, "go"));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(turn.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(history.messages().len(), 2);
    assert_eq!(history.messages()[1]["content"], "go");
}

#[tokio::test]
async fn tool_failure_does_not_retry_side_effects_or_keep_partial_results() {
    let hits = Arc::new(AtomicUsize::new(0));
    let model = Fixed(vec![
        call("a", "count", json!({"n":1})),
        call("b", "fail", json!({})),
    ]);
    let fail = Tool::new("fail", "出错", json!({"type":"object"}), |_: Value| async {
        Err("执行失败".into())
    });
    let mut agent = Agent::new(&model, "test", vec![counter(hits.clone()), fail]).unwrap();
    let mut history = MessageHistory::default();
    assert_eq!(
        agent.run(&mut history, "go").await.unwrap_err().to_string(),
        "执行失败"
    );
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    assert_eq!(history.messages().len(), 1);
}
