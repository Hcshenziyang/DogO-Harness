use super::{ApiError, ApiResult, AppState, api_error, database_error};
use crate::tools::normalize_root;
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(super) fn store_error(error: rusqlite::Error) -> ApiError {
    match error {
        rusqlite::Error::QueryReturnedNoRows => api_error(StatusCode::NOT_FOUND, "项目不存在"),
        other => database_error(other),
    }
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    let projects = state
        .with_store(|store| store.projects())
        .map_err(database_error)?;
    Ok(Json(json!({ "projects": projects })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateProject {
    name: String,
    workspace_root: Option<String>,
}

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    Json(input): Json<CreateProject>,
) -> ApiResult {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "请输入项目名称"));
    }
    let project = state.with_store(|store| {
        let root = input
            .workspace_root
            .as_deref()
            .map(normalize_root)
            .transpose()
            .map_err(|error| api_error(StatusCode::BAD_REQUEST, error))?;
        store
            .create_project(name, root.as_deref())
            .map_err(database_error)
    })?;
    Ok(Json(json!(project)))
}
