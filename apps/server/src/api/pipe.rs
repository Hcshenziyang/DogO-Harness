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

async fn dispatch(app: Router, request: Envelope) -> Result<Value, Box<dyn Error>> {
    let Envelope { path, method, body } = request;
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

pub(super) fn reply(result: Result<Value, Box<dyn Error>>) -> io::Result<()> {
    let response = result.unwrap_or_else(|e| json!({"error":e.to_string()}));
    let mut out = io::stdout().lock();
    writeln!(out, "{response}")?;
    out.flush()
}

// 备份路径只经桌面私有管道传递，不注册为 HTTP 路由。恢复在所有插件退出后执行。
pub(super) async fn serve(
    app: Router,
    state: &super::AppState,
) -> Result<Option<std::path::PathBuf>, Box<dyn Error>> {
    for line in io::stdin().lock().lines() {
        let mut restore = None;
        let response: Result<Value, Box<dyn Error>> = async {
            let request: Envelope = serde_json::from_str(&line?)?;
            if request.method == "POST"
                && matches!(
                    request.path.as_str(),
                    "local-data/backup" | "local-data/restore"
                )
            {
                let folder = std::path::PathBuf::from(
                    request.body["directory"].as_str().ok_or("缺少备份目录")?,
                );
                if !folder.is_absolute() {
                    return Err("请选择绝对路径".into());
                }
                if request.path == "local-data/restore" {
                    if request.body["confirm"] != true {
                        return Err("恢复前需要确认".into());
                    }
                    state.runs.with_maintenance(true, || ())?;
                    restore = Some(folder);
                    return Ok(Value::Null);
                }
                let path = state
                    .runs
                    .with_maintenance(false, || state.store.backup_local(&folder))??;
                return Ok(json!({"directory":path}));
            }
            dispatch(app.clone(), request).await
        }
        .await;
        if restore.is_some() {
            return Ok(restore);
        }
        reply(response)?;
    }
    Ok(None)
}
