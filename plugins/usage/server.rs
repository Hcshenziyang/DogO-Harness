//! 用量汇总插件。只读聚合查询，不改原始计量写入。
use crate::api::AppState;
use crate::plugins::PluginSpec;
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const SPEC: PluginSpec = PluginSpec {
    id: "usage",
    depends_on: &[],
    routes: mount,
    start,
};

fn mount(router: Router<Arc<AppState>>) -> Router<Arc<AppState>> {
    router.route("/api/usage", get(usage))
}

async fn usage(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !state.runs.features().usage {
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

fn start(_state: Arc<AppState>, shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        shutdown.cancelled().await;
    })
}
