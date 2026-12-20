use super::{ApiError, ApiResult, AppState, api_error, database_error};
use axum::{Json, extract::State, http::StatusCode};
use dogo_storage::workspace::normalize_root;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(crate) fn store_error(error: rusqlite::Error) -> ApiError {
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
#[serde(deny_unknown_fields)]
pub(super) struct RenameProject {
    name: String,
}

pub(super) async fn rename(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(input): Json<RenameProject>,
) -> ApiResult {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "请输入项目名称"));
    }
    let project = state
        .with_store(|s| s.rename_project(id, name))
        .map_err(store_error)?;
    Ok(Json(json!(project)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteProject {
    confirm: bool,
}

pub(super) async fn delete(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(input): Json<DeleteProject>,
) -> ApiResult {
    if !input.confirm {
        return Err(api_error(StatusCode::BAD_REQUEST, "请确认删除项目"));
    }
    state.runs.delete_project(id).map_err(super::run_error)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub(super) struct WorkspaceInput {
    root: String,
}

pub(super) async fn workspaces(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> ApiResult {
    let (workspaces, default) = state
        .with_store(|store| store.project_workspace_choices(id))
        .map_err(store_error)?;
    Ok(Json(
        json!({"workspaces":workspaces, "default_workspace_id":default}),
    ))
}

pub(super) async fn set_default_workspace(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(input): Json<WorkspaceInput>,
) -> ApiResult {
    let root = normalize_root(&input.root).map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    let project = state
        .with_store(|store| {
            store.set_default_workspace(id, &root)?;
            store.project(id)
        })
        .map_err(store_error)?;
    Ok(Json(json!(project)))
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

#[derive(Deserialize)]
pub(super) struct SkillQuery {
    name: Option<String>,
}

pub(super) async fn global_skills(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<SkillQuery>,
) -> ApiResult {
    use dogo_harness::tools::skills::catalog;
    tokio::task::block_in_place(|| {
        catalog(state.runs.tools.global_skills()?, query.name.as_deref())
    })
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

pub(super) async fn change_global_skill(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::tools::skills::Change>,
) -> ApiResult {
    use dogo_harness::tools::skills::change;
    tokio::task::block_in_place(|| change(state.runs.tools.global_skills()?, input))
        .map(Json)
        .map_err(|e| api_error(StatusCode::CONFLICT, e))
}

pub(super) async fn skills(
    axum::extract::Query(query): axum::extract::Query<SkillQuery>,
    State(state): State<Arc<AppState>>,
    axum::extract::Path((id, workspace)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    let space = state
        .with_store(|s| s.project_workspaces(id))
        .map_err(store_error)?
        .into_iter()
        .find(|w| w.id == workspace)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "工作空间已解除关联"))?;
    tokio::task::block_in_place(|| {
        dogo_harness::tools::skills::catalog(
            &dogo_harness::tools::skills::Library::project(space.root),
            query.name.as_deref(),
        )
    })
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

pub(super) async fn change_skill(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, workspace)): axum::extract::Path<(i64, i64)>,
    Json(input): Json<dogo_harness::tools::skills::Change>,
) -> ApiResult {
    state.with_store(|store| {
        let space = store
            .project_workspaces(pid)
            .map_err(store_error)?
            .into_iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "目录已解除关联"))?;
        dogo_harness::tools::skills::change(
            &dogo_harness::tools::skills::Library::project(space.root),
            input,
        )
        .map(Json)
        .map_err(|e| api_error(StatusCode::CONFLICT, e))
    })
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
