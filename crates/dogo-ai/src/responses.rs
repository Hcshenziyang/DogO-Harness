//! Responses SSE delivers the complete output, including tool arguments, in response.completed.
use crate::http::{Exchange, Protocol};
use crate::{Completion, Message, ModelInput, TextSink};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

/// 从 Responses API 的 JSON 回包中读取生成状态、错误和模型输出。
#[derive(Deserialize)]
struct ModelResponse {
    #[serde(default)]
    usage: Value,
    status: Option<String>,
    #[serde(default)]
    error: Value,
    /// 生成未完成时的详细原因，例如达到输出长度上限。
    #[serde(default)]
    incomplete_details: Value,
    /// 助手消息、工具调用等输出项。回包省略此字段时按空列表处理。
    output: Option<Vec<Message>>,
}

/// Responses 的终态错误。仅携带可核算的用量，未完成的正文和工具调用不能进入执行循环。
#[derive(Debug)]
pub struct ResponseFailure {
    pub usage: Option<Completion>,
    incomplete: bool,
    reason: Option<&'static str>,
}

impl ResponseFailure {
    pub fn completion(error: &crate::Error) -> Option<&Completion> {
        error.downcast_ref::<Self>()?.usage.as_ref()
    }

    pub fn is_incomplete(&self) -> bool {
        self.incomplete
    }

    fn new(incomplete: bool, usage: &Value, fields: &[&Value]) -> Self {
        // 上游 message、code 和 reason 都可能回显输入，只保留固定原因。
        const REASONS: &[&str] = &[
            "max_output_tokens",
            "content_filter",
            "server_error",
            "rate_limit_exceeded",
            "invalid_prompt",
            "invalid_request_error",
            "model_not_found",
            "insufficient_quota",
        ];
        let mut reason = fields.iter().find_map(|error| {
            ["reason", "code", "type", "message"]
                .into_iter()
                .find_map(|key| {
                    let value = error[key].as_str()?;
                    REASONS.iter().copied().find(|&name| name == value)
                })
        });
        // 明确的输出终止原因优先，避免因附带文案误判拒窗并重发。
        if !matches!(reason, Some("max_output_tokens" | "content_filter"))
            && fields.iter().any(|error| crate::is_context_error(error))
        {
            reason = Some("context_length_exceeded");
        }
        Self {
            usage: Completion::reported_usage(usage),
            incomplete,
            reason,
        }
    }
}

impl std::fmt::Display for ResponseFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.reason == Some("context_length_exceeded") {
            return f.write_str("context_length_exceeded");
        }
        f.write_str(if self.incomplete {
            "模型响应未完成"
        } else {
            "模型请求失败"
        })?;
        if let Some(reason) = self.reason {
            write!(f, "：{reason}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ResponseFailure {}

impl ModelResponse {
    fn finish(self) -> crate::Result<Completion> {
        if !self.error.is_null() || self.status.as_deref().is_some_and(|s| s != "completed") {
            return Err(ResponseFailure::new(
                self.status.as_deref() == Some("incomplete"),
                &self.usage,
                &[&self.incomplete_details, &self.error],
            )
            .into());
        }
        Ok(Completion::new(
            self.output.unwrap_or_default(),
            &self.usage,
        ))
    }
}

/// 两类 Responses 连接使用同一历史编码。直接从借用的消息构造请求，避免复制长工具结果和图片。
#[derive(Serialize)]
pub struct ResponsesRequest<'a> {
    #[serde(flatten)]
    pub options: Value,
    #[serde(serialize_with = "serialize_input")]
    pub input: &'a [Message],
}

fn serialize_input<S: Serializer>(history: &[Message], serializer: S) -> Result<S::Ok, S::Error> {
    struct Item<'a>(&'a Message);
    impl Serialize for Item<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            // 仅移除消息顶层的内部标记。正文、工具参数和嵌套值保持原样。
            match self.0.as_object() {
                Some(fields) => serializer
                    .collect_map(fields.iter().filter(|(key, _)| !key.starts_with("dogo_"))),
                None => self.0.serialize(serializer),
            }
        }
    }
    serializer.collect_seq(history.iter().map(Item))
}

pub(super) async fn infer(
    request: reqwest::RequestBuilder,
    model: &str,
    prompt: &ModelInput<'_>,
    trace: &mut Exchange,
) -> Result<Completion, crate::Error> {
    let instructions = prompt.instructions.as_ref();
    let effort = prompt.effort;
    let mut body = serde_json::json!({
        "model": model,
        "stream": true,
        // 由调用方提供完整历史，无需服务端保存会话。
        "store": false,
        "tools": prompt.tools,
        "parallel_tool_calls": true
    });

    if !effort.is_empty() {
        body["reasoning"] = serde_json::json!({"effort":if effort=="off"{"none"}else{effort}});
    }
    if !instructions.is_empty() {
        body["instructions"] = Value::String(instructions.to_owned());
    }
    let request = request.json(&ResponsesRequest {
        options: body,
        input: &prompt.input,
    });
    let response = trace.open(Protocol::Responses, request).await?;
    if trace.streaming {
        return read_stream(response, prompt.partial, trace).await;
    }
    trace.wait(response.json::<ModelResponse>()).await?.finish()
}

impl Exchange {
    /// 订阅授权使用专用请求体，也共享首次输出与流式空闲时限。
    pub async fn send_responses_stream(
        &mut self,
        request: reqwest::RequestBuilder,
        partial: Option<&dyn TextSink>,
    ) -> crate::Result<Completion> {
        let response = self.open(Protocol::Responses, request).await?;
        read_stream(response, partial, self).await
    }
}

pub async fn stream(
    response: reqwest::Response,
    partial: Option<&dyn TextSink>,
) -> crate::Result<Completion> {
    let mut trace = Exchange::default();
    trace.start(Protocol::Responses);
    read_stream(response, partial, &mut trace).await
}

async fn read_stream(
    mut response: reqwest::Response,
    partial: Option<&dyn TextSink>,
    trace: &mut Exchange,
) -> Result<Completion, crate::Error> {
    let mut decoder = crate::http::sse::Decoder::default();
    while let Some(chunk) = trace.wait(response.chunk()).await? {
        trace.received(chunk.len());
        let mut bytes = chunk.as_ref();
        while let Some(data) = decoder.next(&mut bytes) {
            if let Some(output) = event(data, partial, trace)? {
                return Ok(output);
            }
        }
    }
    Err("模型响应中断，未收到 response.completed".into())
}

fn event(
    data: &[u8],
    partial: Option<&dyn TextSink>,
    trace: &mut Exchange,
) -> Result<Option<Completion>, crate::Error> {
    if data == b"[DONE]" {
        return Err("模型响应缺少完成事件".into());
    }
    let mut event: Value = serde_json::from_slice(data)?;
    let kind = event["type"].as_str().unwrap_or_default();
    // 增量包括正文、推理摘要、工具参数等。created、in_progress 和心跳不代表生成了内容。
    if kind.starts_with("response.")
        && kind.ends_with(".delta")
        && event["delta"].as_str().is_some_and(|s| !s.is_empty())
    {
        trace.progress();
    }
    match event["type"].as_str() {
        Some("response.output_text.delta") => {
            if let (Some(partial), Some(text)) = (partial, event["delta"].as_str()) {
                partial.push(text);
            }
        }
        Some("response.completed" | "response.failed" | "response.incomplete" | "error") => {
            let response = &event["response"];
            let status = response["status"].as_str();
            if kind != "response.completed"
                || status.is_some_and(|s| s != "completed")
                || !response["error"].is_null()
                || !event["error"].is_null()
            {
                let incomplete = kind == "response.incomplete"
                    || (kind == "response.completed" && status == Some("incomplete"));
                return Err(ResponseFailure::new(
                    incomplete,
                    response.get("usage").unwrap_or(&event["usage"]),
                    &[
                        &response["incomplete_details"],
                        &response["error"],
                        &event["error"],
                        &event,
                    ],
                )
                .into());
            }
            let Some(Value::Array(output)) = event
                .get_mut("response")
                .and_then(|r| r.get_mut("output"))
                .map(Value::take)
            else {
                return Err("模型响应缺少输出".into());
            };
            return Ok(Some(Completion::new(output, &event["response"]["usage"])));
        }
        _ => {}
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, response::IntoResponse, routing::get};

    #[test]
    fn wire_input_filters_only_internal_message_fields() {
        let history = [serde_json::json!({
            "type":"message", "role":"user", "dogo_ephemeral":true, "dogo_withheld":true,
            "content":[{"type":"input_text","text":"dogo_steer","dogo_name":"user data"}]
        })];
        let request = ResponsesRequest {
            options: serde_json::json!({"stream":true}),
            input: &history,
        };
        let bytes = serde_json::to_vec(&request).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["stream"], true);
        assert_eq!(body["input"][0]["content"], history[0]["content"]);
        assert!(body["input"][0].get("dogo_ephemeral").is_none());
        assert!(body["input"][0].get("dogo_withheld").is_none());
        assert_eq!(history[0]["dogo_ephemeral"], true);
    }

    #[test]
    fn rejection_codes_without_message_are_detected_only_on_error_events() {
        let mut trace = Exchange::default();
        for data in [
            r#"{"type":"response.failed","response":{"error":{"code":"context_length_exceeded"}}}"#,
            r#"{"type":"error","code":"context_length_exceeded","message":"SECRET"}"#,
            r#"{"type":"error","error":{"message":"maximum context length 4096; SECRET"}}"#,
        ] {
            let err = event(data.as_bytes(), None, &mut trace).unwrap_err();
            assert_eq!(err.to_string(), "context_length_exceeded");
        }
        let partial = std::sync::Mutex::new(String::new());
        event(
            br#"{"type":"response.output_text.delta","delta":"context_length_exceeded"}"#,
            Some(&partial),
            &mut trace,
        )
        .unwrap();
        assert_eq!(partial.into_inner().unwrap(), "context_length_exceeded");
        let length = event(br#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#, None, &mut trace).unwrap_err();
        assert_eq!(length.to_string(), "模型响应未完成：max_output_tokens");
        assert!(ResponseFailure::completion(&length).is_none());
    }

    #[test]
    fn incomplete_responses_keep_only_reported_usage_and_never_deliver_output() {
        let body = serde_json::json!({
            "status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"},
            "usage":{"input_tokens":8000, "output_tokens":1000, "input_tokens_details":{"cached_tokens":200},
                     "other":"SECRET"},
            "output":[{"type":"function_call","arguments":"SECRET"}]
        });
        let json = serde_json::from_value::<ModelResponse>(body.clone()).unwrap();
        let sse = serde_json::json!({"type":"response.incomplete", "response":body,
            "message":"SECRET maximum context length"});
        let conflicting = serde_json::json!({"type":"response.completed", "response":body});
        for error in [
            json.finish().unwrap_err(),
            event(sse.to_string().as_bytes(), None, &mut Exchange::default()).unwrap_err(),
            event(
                conflicting.to_string().as_bytes(),
                None,
                &mut Exchange::default(),
            )
            .unwrap_err(),
        ] {
            assert!(
                error
                    .downcast_ref::<ResponseFailure>()
                    .unwrap()
                    .is_incomplete()
            );
            assert_eq!(error.to_string(), "模型响应未完成：max_output_tokens");
            assert!(!format!("{error:?}").contains("SECRET"));
            let reply = ResponseFailure::completion(&error).unwrap();
            assert!(reply.items.is_empty() && reply.single_text().is_none());
            let meter = reply.meter(100, None);
            assert_eq!(meter["tokens"], 9000);
            assert_eq!(meter["cached"], 200);
            assert_eq!(meter["estimated"], false);
        }
    }

    #[test]
    fn failures_redact_server_text_and_do_not_invent_usage() {
        for usage in [
            serde_json::json!({}),
            serde_json::json!({"input_tokens":10}),
            serde_json::json!({"total_tokens":-2}),
            serde_json::json!({"total_tokens":"9000"}),
        ] {
            let response = serde_json::json!({"status":"failed","output":null,"error":{
                "code":"server_error", "message":"SECRET"},"usage":usage});
            let error = serde_json::from_value::<ModelResponse>(response)
                .unwrap()
                .finish()
                .unwrap_err();
            assert!(
                !error
                    .downcast_ref::<ResponseFailure>()
                    .unwrap()
                    .is_incomplete()
            );
            assert_eq!(error.to_string(), "模型请求失败：server_error");
            assert!(ResponseFailure::completion(&error).is_none());
        }
        let error = event(
            br#"{"type":"response.failed","response":{"error":{"code":"context_length_exceeded","message":"SECRET"},"usage":{"total_tokens":9000}}}"#,
            None, &mut Exchange::default()
        ).unwrap_err();
        assert_eq!(error.to_string(), "context_length_exceeded");
        assert_eq!(
            ResponseFailure::completion(&error).unwrap().meter(0, None)["tokens"],
            9000
        );
    }

    #[tokio::test]
    async fn responses_stream_returns_native_calls_and_requires_completion() {
        let payload = concat!(
            "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"检查\"}\r\n\r\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"function_call\",\"namespace\":\"dogo\",\"call_id\":\"c1\",\"name\":\"echo\",\"arguments\":\"{}\"}]}}\n\n"
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/",
            get(move || async move {
                ([("Content-Type", "text/event-stream")], payload).into_response()
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let partial = std::sync::Mutex::new(String::new());
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        let calls = stream(response, Some(&partial)).await.unwrap();
        assert_eq!(calls.items[0]["name"], "echo");
        assert_eq!(calls.items[0]["call_id"], "c1");
        assert_eq!(partial.into_inner().unwrap(), "检查");
        assert!(event(b"[DONE]", None, &mut Exchange::default()).is_err());
        assert!(
            event(
                br#"{"type":"response.failed"}"#,
                None,
                &mut Exchange::default()
            )
            .is_err()
        );
        server.abort();
    }
}
