//! 只经由公共接口运行，不引入宿主或 HTTP。
use dogo_agent::{Agent, Event, EventSink, FinishReason, MessageHistory, Tool, ToolError};
use dogo_ai::{Completion, Message, Model, ModelInput, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Default)]
struct Events(Mutex<Vec<String>>);

impl Events {
    fn trace(self) -> String {
        self.0.into_inner().unwrap().join(" | ")
    }
}

impl EventSink for Events {
    fn emit(&self, event: Event<'_>) {
        let entry = match event {
            Event::AgentStarted => "start".into(),
            Event::AgentFinished { reason } => match reason {
                FinishReason::Completed => "completed".into(),
                FinishReason::Failed => "failed".into(),
                FinishReason::Cancelled => "cancelled".into(),
            },
            Event::StepStarted { step } => format!("step {step}"),
            Event::StepFinished { step } => format!("end {step}"),
            Event::InferenceStarted => "infer".into(),
            Event::TextDelta(text) => format!("delta {text}"),
            Event::Completion(_) => "reply".into(),
            Event::InferenceFinished { error } => {
                if error.is_some() { "error" } else { "ok" }.into()
            }
            Event::ToolStarted(call) => format!("call {}", call.call_id),
            Event::ToolProgress { call_id, message } => format!("{call_id} {message}"),
            Event::ToolFinished(result) => format!("{} {}", result.call_id, result.status.as_str()),
        };
        self.0.lock().unwrap().push(entry);
    }
}

/// 第一次请求一批工具，收到全部结果后作答。
struct ToolBatch(Vec<Message>);

impl Model for ToolBatch {
    async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
        let count = input
            .input
            .iter()
            .filter(|m| m["type"] == "function_call_output")
            .count();
        if let Some(stream) = input.partial {
            assert!(!stream.has_output());
            stream.push(if count == 0 { "查" } else { "答" });
            assert!(stream.has_output());
        }
        let items = if count == 0 {
            self.0.clone()
        } else {
            assert_eq!(count, self.0.len());
            vec![json!({"type":"message","role":"assistant","content":"答"})]
        };
        Ok(Completion::new(items, &Value::Null))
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
async fn rejects_invalid_call_envelopes_before_invoking_any_handler() {
    let hits = Arc::new(AtomicUsize::new(0));
    let first = call("a", "count", json!({"n":1}));
    let mut unfinished = call("b", "count", json!({"n":2}));
    unfinished["status"] = json!("in_progress");
    for invalid in [
        call("b", "", json!({"n":2})),
        call("", "count", json!({"n":2})),
        first.clone(),
        unfinished,
    ] {
        let model = ToolBatch(vec![first.clone(), invalid.clone()]);
        let mut agent = Agent::new(&model, "test", vec![counter(hits.clone())]).unwrap();
        let mut history = MessageHistory::default();
        let events = Events::default();
        assert!(
            agent
                .run_with_events(&mut history, "go", &events)
                .await
                .is_err(),
            "{invalid}"
        );
        assert!(events.trace().ends_with("reply | error | end 1 | failed"));
        assert_eq!(history.messages().len(), 1);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
    }
    assert!(
        Agent::new(
            &ToolBatch(vec![]),
            "test",
            vec![counter(hits.clone()), counter(hits)]
        )
        .is_err()
    );
}

#[tokio::test]
async fn mixed_batch_reports_each_outcome_and_continues_with_fresh_stream_state() {
    let model = ToolBatch(vec![
        call("a", "count", json!({"n":1})),
        call("b", "fail", json!({})),
        call("c", "lost", json!({})),
    ]);
    let fail = Tool::new("fail", "失败", json!({}), |_: Value| async {
        Err(ToolError::failed("文件不存在"))
    });
    let lost = Tool::new("lost", "断线", json!({}), |_: Value| async {
        Err(ToolError::unknown("连接中断"))
    });
    let mut agent = Agent::new(&model, "test", vec![counter(Arc::default()), fail, lost]).unwrap();
    let mut history = MessageHistory::default();
    let events = Events::default();
    assert_eq!(
        agent
            .run_with_events(&mut history, "go", &events)
            .await
            .unwrap(),
        "答"
    );
    let results = &history.messages()[4..7];
    assert_eq!(results[0]["output"], "1");
    for (result, status, message) in [
        (&results[1], "failed", "文件不存在"),
        (&results[2], "unknown", "连接中断"),
    ] {
        let body: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
        assert_eq!(body, json!({"status":status,"error":message}));
    }
    assert_eq!(
        events.trace(),
        concat!(
            "start | step 1 | infer | delta 查 | reply | ok | ",
            "call a | a completed | call b | b failed | call c | c unknown | end 1 | ",
            "step 2 | infer | delta 答 | reply | ok | end 2 | completed"
        )
    );
}

#[tokio::test]
async fn missing_tool_and_bad_arguments_skip_only_the_affected_calls() {
    let mut malformed = call("e", "count", json!({}));
    malformed["arguments"] = json!("{");
    let model = ToolBatch(vec![
        call("a", "missing", json!({"n":2})),
        call("b", "count", json!({"n":"2"})),
        call("c", "count", json!([2])),
        call("d", "count", json!({"n":2, "oops":1})),
        malformed,
        call("f", "count", json!({"n":3})),
    ]);
    let hits = Arc::new(AtomicUsize::new(0));
    let mut agent = Agent::new(&model, "test", vec![counter(hits.clone())]).unwrap();
    let mut history = MessageHistory::default();
    assert_eq!(agent.run(&mut history, "go").await.unwrap(), "答");
    for result in &history.messages()[7..12] {
        let body: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
        assert_eq!(body["status"], "not_executed");
        assert!(!body["error"].as_str().unwrap().is_empty());
    }
    assert_eq!(history.messages()[12]["output"], "3");
    assert_eq!(hits.load(Ordering::Relaxed), 1);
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
    let model = ToolBatch(vec![call("a", "wait", json!({}))]);
    let tool = Tool::new("wait", "等待", json!({"type":"object"}), |_: Value| {
        std::future::pending()
    });
    let mut agent = Agent::new(&model, "test", vec![tool]).unwrap();
    let mut history = MessageHistory::default();
    history.add_user("prior");
    let events = Events::default();
    {
        let mut turn = std::pin::pin!(agent.run_with_events(&mut history, "go", &events));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(turn.as_mut().poll(&mut cx).is_pending());
    }
    assert!(events.trace().ends_with("end 1 | cancelled"));
    assert_eq!(history.messages().len(), 2);
    assert_eq!(history.messages()[1]["content"], "go");
}

#[tokio::test]
async fn fatal_error_preserves_source_and_does_not_retry_or_keep_partial_results() {
    let hits = Arc::new(AtomicUsize::new(0));
    let model = ToolBatch(vec![
        call("a", "count", json!({"n":1})),
        call("b", "fail", json!({})),
    ]);
    let fail = Tool::new("fail", "出错", json!({"type":"object"}), |_: Value| async {
        Err(ToolError::Fatal(std::io::Error::other("记录失败").into()))
    });
    let mut agent = Agent::new(&model, "test", vec![counter(hits.clone()), fail]).unwrap();
    let mut history = MessageHistory::default();
    let events = Events::default();
    let error = agent
        .run_with_events(&mut history, "go", &events)
        .await
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().to_string(),
        "记录失败"
    );
    assert!(events.trace().ends_with("end 1 | failed"));
    assert_eq!(hits.load(Ordering::Relaxed), 1);
    assert_eq!(history.messages().len(), 1);
}

#[tokio::test]
async fn dropping_during_inference_closes_the_request_without_a_reply() {
    struct Waiting;
    impl Model for Waiting {
        async fn complete(&self, _: ModelInput<'_>) -> Result<Completion> {
            std::future::pending().await
        }
    }
    let mut agent = Agent::new(&Waiting, "test", vec![]).unwrap();
    let mut history = MessageHistory::default();
    let events = Events::default();
    {
        let mut run = std::pin::pin!(agent.run_with_events(&mut history, "go", &events));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(run.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(
        events.trace(),
        "start | step 1 | infer | error | end 1 | cancelled"
    );
    assert_eq!(history.messages().len(), 1);
}

#[tokio::test]
async fn observer_cannot_abort_a_tool_or_break_pairing() {
    struct Broken;
    impl EventSink for Broken {
        fn emit(&self, event: Event<'_>) {
            if matches!(event, Event::ToolFinished(_)) {
                panic!("观察者出错");
            }
        }
    }
    let model = ToolBatch(vec![call("a", "count", json!({"n":2}))]);
    let mut agent = Agent::new(&model, "test", vec![counter(Arc::default())]).unwrap();
    let mut history = MessageHistory::default();
    assert_eq!(
        agent
            .run_with_events(&mut history, "go", &Broken)
            .await
            .unwrap(),
        "答"
    );
    assert_eq!(history.messages()[2]["output"], "2");
}
