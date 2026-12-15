//! 桌面进程只通过私有管道调用同一套路由。每行一次请求和响应，模型工作由队列异步处理。
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, BufRead, Write},
};
use tower::ServiceExt;

#[derive(Deserialize)]
struct Envelope {
    path: String,
    method: String,
    body: Value,
}

async fn dispatch(app: Router, line: &str) -> Result<Value, Box<dyn Error>> {
    let Envelope { path, method, body } = serde_json::from_str(line)?;
    let request = Request::builder()
        .method(method.as_str())
        .uri(format!("/api/{path}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.oneshot(request).await?;
    let status = response.status();
    let data = to_bytes(response.into_body(), usize::MAX).await?;
    if data.is_empty() && status.is_success() {
        return Ok(json!({}));
    }
    if status.is_success() {
        return Ok(serde_json::from_slice(&data)?);
    }
    let message = serde_json::from_slice::<Value>(&data)
        .ok()
        .and_then(|body| body["error"].as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{status} {}", String::from_utf8_lossy(&data)));
    Ok(json!({ "error": message }))
}

pub(super) async fn serve(app: Router) -> Result<(), Box<dyn Error>> {
    for line in io::stdin().lock().lines() {
        let response = dispatch(app.clone(), &line?)
            .await
            .unwrap_or_else(|e| json!({"error": e.to_string()}));
        let mut out = io::stdout().lock();
        writeln!(out, "{response}")?;
        out.flush()?;
    }
    Ok(())
}
