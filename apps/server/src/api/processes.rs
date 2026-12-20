//! 管理已存在的进程。此处不接受启动命令或终端输入。
use super::{ApiResult, AppState, api_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
pub(crate) struct Scope {
    pub pid: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct SessionPath {
    pub pid: Option<i64>,
    pub tid: String,
}

pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    Path(scope): Path<Scope>,
) -> ApiResult {
    Ok(Json(state.runs.tools.sessions.list(scope.pid)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Action {
    action: String,
}

pub(super) async fn control(
    State(state): State<Arc<AppState>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<Action>,
) -> ApiResult {
    manage(&state, &path, &body.action)
}

pub(crate) fn manage(state: &AppState, path: &SessionPath, action: &str) -> ApiResult {
    state
        .runs
        .tools
        .sessions
        .control(path.pid, &path.tid, None, action)
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}
