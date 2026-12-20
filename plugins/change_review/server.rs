//! 管理端提交逐文件、逐段选择。只读记录由宿主提供，写回交给运行服务复核。
use crate::api::{ApiResult, AppState, run_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, State},
    routing::post,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "change_review",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route(
            "/api/conversations/{id}/runs/{run}/changes",
            post(select_changes),
        )
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

#[derive(Deserialize)]
struct Selection {
    files: Vec<dogo_storage::Pick>,
}

async fn select_changes(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(request): Json<Selection>,
) -> ApiResult {
    let count = state
        .runs
        .select_changes(chat, run, &request.files)
        .map_err(run_error)?;
    Ok(Json(json!({"updated":count})))
}
