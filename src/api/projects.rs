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

#[derive(Deserialize)]
pub(super) struct WorkspaceInput {
    root: String,
}

pub(super) async fn workspaces(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> ApiResult {
    let workspaces = state
        .with_store(|store| store.project_workspaces(id))
        .map_err(store_error)?;
    Ok(Json(json!({"workspaces":workspaces})))
}

pub(super) async fn attach(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(input): Json<WorkspaceInput>,
) -> ApiResult {
    let root = normalize_root(&input.root).map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    let workspace = state
        .with_store(|store| store.attach_workspace(id, &root))
        .map_err(store_error)?;
    Ok(Json(json!({"id":workspace,"root":root})))
}

pub(super) async fn skills(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((id, workspace)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    let space = state
        .with_store(|s| s.project_workspaces(id))
        .map_err(store_error)?
        .into_iter()
        .find(|w| w.id == workspace)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "工作空间已解除关联"))?;
    let found = tokio::task::block_in_place(|| crate::tools::skills(&space.root))
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    let list:Vec<_>=found.into_iter().map(|(name,(path,description))|json!({"name":name,"path":path,"description":description})).collect();
    Ok(Json(json!({"skills":list})))
}

pub(super) async fn detach(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((id, workspace)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    if !state
        .with_store(|store| store.detach_workspace(id, workspace))
        .map_err(database_error)?
    {
        return Err(api_error(StatusCode::NOT_FOUND, "工作空间未关联"));
    }
    Ok(Json(json!({})))
}
