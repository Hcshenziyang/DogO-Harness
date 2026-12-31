//! 任务总览与项目模型请求优先级。全局监视和计划编辑由各自插件提供。
use super::*;
use dogo_harness::runs::ProjectPriority;
#[derive(Deserialize)]
pub(super) struct Filter {
    before: Option<i64>,
    status: Option<String>,
    project: Option<i64>,
    chat: Option<i64>,
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Filter>,
) -> ApiResult {
    let mut data = state
        .with_store(|s| {
            s.dashboard(
                query.before,
                query.status.as_deref(),
                query.project,
                query.chat,
            )
        })
        .map_err(database_error)?;
    data["priorities"] = json!(state.store.project_priorities().map_err(database_error)?);
    Ok(Json(data))
}

/// 项目设置无需拉取任务内容或对话历史。
pub(super) async fn priorities(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .with_store(|store| store.project_priorities())
        .map(|priorities| Json(json!(priorities)))
        .map_err(database_error)
}

pub(super) async fn set_project_priority(
    State(state): State<Arc<AppState>>,
    Json(input): Json<ProjectPriority>,
) -> ApiResult {
    state.runs.set_project_priority(input).map_err(run_error)?;
    Ok(Json(json!({})))
}
