//! 直接组合独立模型和工具。检查网络上真正的 JSON，无需启动 DogO 或创建数据库。
use axum::{Json, Router, routing::post};
use dogo_agent::{Agent, MessageHistory, Tool, ToolError};
use dogo_ai::http::{HttpModel, Protocol};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

fn fixture(protocol: Protocol, first: bool) -> Value {
    let args = json!({"value":21}).to_string();
    match (protocol, first) {
        (Protocol::Responses, true) => json!({"output":[{
            "type":"function_call","call_id":"bad","name":"double","arguments":"{"
        },{
            "type":"function_call","call_id":"c","name":"double","arguments":args
        }]}),
        (Protocol::Responses, false) => json!({"output":[{
            "type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]
        }]}),
        (_, true) => json!({"choices":[{"finish_reason":"tool_calls","message":{
            "role":"assistant","reasoning_content":"same-route","tool_calls":[{
                "type":"function","id":"bad","function":{"name":"double","arguments":"{"}
            },{
                "type":"function","id":"c","function":{"name":"double","arguments":args}
            }]
        }}]}),
        (_, false) => {
            json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"done"}}]})
        }
    }
}

#[tokio::test]
async fn http_model_round_trip_filters_history_and_replays_tool_results() {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    for protocol in [
        Protocol::ChatCompletions,
        Protocol::Omlx,
        Protocol::Responses,
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let app = Router::new().route(
            "/",
            post(move |Json(body): Json<Value>| {
                let mut log = log.lock().unwrap();
                log.push(body);
                let reply = fixture(protocol, log.len() == 1);
                async move { Json(reply) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let model = HttpModel {
            protocol,
            request: || client.post(&url),
        };
        let tool = Tool::new(
            "double",
            "乘二",
            json!({"type":"object","properties":{"value":{"type":"integer"}}}),
            |arg: Value| async move {
                Ok((arg["value"]
                    .as_u64()
                    .ok_or_else(|| ToolError::not_executed("缺少数值"))?
                    * 2)
                .to_string())
            },
        );
        let mut agent = Agent::new(&model, "active", vec![tool]).unwrap();
        let mut history = MessageHistory::from(vec![
            json!({"type":"message", "role":"user", "content":"previous",
                "dogo_images":["local-id"], "dogo_ephemeral":true, "dogo_steer":1}),
            json!({"type":"message", "role":"assistant", "content":"visible",
                "dogo_model":"previous-route", "dogo_reasoning":"hidden-data"}),
        ]);
        assert_eq!(agent.run(&mut history, "go").await.unwrap(), "done");
        server.abort();

        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 2);
        for request in sent.iter() {
            assert_eq!(request["model"], "active");
            let body = request.to_string();
            assert!(body.contains("visible"));
            assert!(!body.contains("hidden-data") && !body.contains("previous-route"));
            assert!(!body.contains("dogo_model") && !body.contains("dogo_reasoning"));
            assert!(!body.contains("dogo_") && !body.contains("local-id"));
        }
        assert_eq!(history.messages()[1]["dogo_reasoning"], "hidden-data");
        assert_eq!(history.messages()[0]["dogo_images"][0], "local-id");
        // 两种协议都保留坏参数的调用，按 ID 返回未执行原因，继续同批有效调用。
        let rejected = if protocol == Protocol::Responses {
            let item = &sent[1]["input"][5];
            assert_eq!(item["call_id"], "bad");
            &item["output"]
        } else {
            let item = &sent[1]["messages"][4];
            assert_eq!(item["tool_call_id"], "bad");
            &item["content"]
        };
        let body: Value = serde_json::from_str(rejected.as_str().unwrap()).unwrap();
        assert_eq!(body["status"], "not_executed");
        assert!(body["error"].is_string());
        if protocol == Protocol::Responses {
            assert_eq!(sent[0]["tools"][0]["name"], "double");
            assert_eq!(
                sent[1]["input"][6],
                json!({"type":"function_call_output","call_id":"c","output":"42"})
            );
        } else {
            assert_eq!(sent[0]["tools"][0]["function"]["name"], "double");
            assert_eq!(sent[1]["messages"][3]["reasoning_content"], "same-route");
            assert_eq!(
                sent[1]["messages"][5],
                json!({"role":"tool","tool_call_id":"c","content":"42"})
            );
            assert_eq!(
                sent[1]["chat_template_kwargs"].is_object(),
                protocol == Protocol::Omlx
            );
        }
    }
}
