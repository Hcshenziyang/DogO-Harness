//! Responses SSE delivers the complete output, including tool arguments, in response.completed.
use super::Completion;
use serde_json::Value;
use std::{error::Error, sync::Mutex};

pub(super) async fn stream(
    mut response: reqwest::Response,
    partial: Option<&Mutex<String>>,
) -> Result<Completion, Box<dyn Error>> {
    let mut buffer = Vec::new();
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        buffer.extend_from_slice(&chunk);
        let mut consumed = 0;
        while let Some(n) = buffer[consumed..].iter().position(|b| *b == b'\n') {
            let line = &buffer[consumed..consumed + n];
            consumed += n + 1;
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() && !data.is_empty() {
                if let Some(output) = event(&data, partial)? {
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
    Err("订阅响应中断，未收到 response.completed".into())
}

fn event(
    data: &[u8],
    partial: Option<&Mutex<String>>,
) -> Result<Option<Completion>, Box<dyn Error>> {
    if data == b"[DONE]" {
        return Err("订阅响应缺少完成事件".into());
    }
    let event: Value = serde_json::from_slice(data)?;
    match event["type"].as_str() {
        Some("response.output_text.delta") => {
            if let (Some(partial), Some(text)) = (partial, event["delta"].as_str()) {
                partial.lock().unwrap().push_str(text);
            }
        }
        Some("response.completed") => {
            let output = event["response"]["output"]
                .as_array()
                .ok_or("订阅响应缺少输出")?;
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
    async fn subscription_stream_returns_native_calls_and_requires_completion() {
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
        let partial = Mutex::new(String::new());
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
        assert!(event(b"[DONE]", None).is_err());
        assert!(event(br#"{"type":"response.failed"}"#, None).is_err());
        server.abort();
    }
}
