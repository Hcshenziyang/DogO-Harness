//! 用量汇总插件。只读聚合查询，不改原始计量写入。
use crate::api::AppState;
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "usage",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(Router::new().route("/api/usage", get(usage)))
}

async fn usage(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state.features.usage {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "功能 usage 已关闭，请启用后重启服务"})),
        ));
    }
    state
        .with_store(|store| store.usage())
        .map(Json)
        .map_err(|error| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": error.to_string()})),
            )
        })
}
