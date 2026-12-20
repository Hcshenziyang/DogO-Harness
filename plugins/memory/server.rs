//! 管理端项目笔记。项目归属和版本比较仍在宿主的存储事务中校验。
use crate::api::{ApiResult, AppState, api_error, project_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::get,
};
use serde::Deserialize;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "memory",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route("/api/projects/{pid}/notes", get(notes).put(save_notes))
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Notes {
    revision: i64,
    body: String,
}
async fn notes(State(state): State<Arc<AppState>>, Path(pid): Path<i64>) -> ApiResult {
    state
        .with_store(|s| s.notebook(pid))
        .map(Json)
        .map_err(project_error)
}
async fn save_notes(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<i64>,
    Json(input): Json<Notes>,
) -> ApiResult {
    if input.body.len() > 16384 {
        return Err(api_error(StatusCode::BAD_REQUEST, "项目笔记最多 16 KiB"));
    }
    state
        .with_store(|s| s.save_notebook(pid, input.revision, &input.body))
        .map_err(project_error)?
        .map(Json)
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "笔记已更新，请重新打开后合并"))
}
