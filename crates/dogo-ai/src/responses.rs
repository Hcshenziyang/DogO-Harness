//! Responses SSE delivers the complete output, including tool arguments, in response.completed.
use crate::http::{Exchange, Protocol};
use crate::{Completion, Message, ModelInput, TextSink};
use serde::Deserialize;
use serde_json::Value;

/// 从 Responses API 的 JSON 回包中读取生成状态、错误和模型输出。
#[derive(Deserialize)]
struct ModelResponse {
    #[serde(default)]
    usage: Value,
    status: Option<String>,
    error: Option<Value>,
    /// 生成未完成时的详细原因，例如达到输出长度上限。
    incomplete_details: Option<Value>,
    /// 助手消息、工具调用等输出项。回包省略此字段时按空列表处理。
    #[serde(default)]
    output: Vec<Message>,
}

/// 准备 Responses 的历史副本，不将 Chat 专有的回放数据和内部路由标识发送到上游。
pub fn input(history: &[Message]) -> Value {
    let mut items = history.to_vec();
    for item in &mut items {
        if let Some(fields) = item.as_object_mut() {
            fields.remove("dogo_reasoning");
            fields.remove("dogo_model");
            fields.remove("dogo_images");
        }
    }
    Value::Array(items)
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

    body["input"] = input(&prompt.input);
    if !effort.is_empty() {
        body["reasoning"] = serde_json::json!({"effort":if effort=="off"{"none"}else{effort}});
    }
    if !instructions.is_empty() {
        body["instructions"] = Value::String(instructions.to_owned());
    }
    let response = trace.open(Protocol::Responses, request.json(&body)).await?;
    if trace.streaming {
        return read_stream(response, prompt.partial, trace).await;
    }
    let response: ModelResponse = trace.wait(response.json()).await?;

    if let Some(error) = response.error {
        return Err(format!(
            "模型请求失败：{}",
            error["message"].as_str().unwrap_or("未知错误")
        )
        .into());
    }
    if let Some(status) = response.status
        && status != "completed"
    {
        let reason = response
            .incomplete_details
            .as_ref()
            .and_then(|details| details["reason"].as_str());
        return Err(format!("模型响应未完成：{}", reason.unwrap_or(&status)).into());
    }
    Ok(Completion::new(response.output, &response.usage))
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
    let mut buffer = Vec::new();
    let mut data = Vec::new();
    while let Some(chunk) = trace.wait(response.chunk()).await? {
        trace.received(chunk.len());
        buffer.extend_from_slice(&chunk);
        let mut consumed = 0;
        while let Some(n) = buffer[consumed..].iter().position(|b| *b == b'\n') {
            let line = &buffer[consumed..consumed + n];
            consumed += n + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() && !data.is_empty() {
                if let Some(output) = event(&data, partial, trace)? {
                    return Ok(output);
                }
                data.clear();
            } else if let Some(payload) = line.strip_prefix(b"data:") {
                if !data.is_empty() {
                    data.push(b'\n')
                }
                data.extend_from_slice(payload.strip_prefix(b" ").unwrap_or(payload));
            }
        }
        buffer.drain(..consumed);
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
    let event: Value = serde_json::from_slice(data)?;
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
        Some("response.completed") => {
            let output = event["response"]["output"]
                .as_array()
                .ok_or("模型响应缺少输出")?;
            return Ok(Some(Completion::new(
                output.clone(),
                &event["response"]["usage"],
            )));
        }
        Some("response.failed" | "response.incomplete" | "error") => {
            let reason = event["response"]["error"]["message"]
                .as_str()
                .or(event["response"]["incomplete_details"]["reason"].as_str())
                .or(event["message"].as_str())
                .unwrap_or("模型未完成请求");
            return Err(reason.to_owned().into());
        }
        _ => {}
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, response::IntoResponse, routing::get};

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
