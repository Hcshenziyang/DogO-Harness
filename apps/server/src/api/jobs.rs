//! 运行总览与计划任务的接口。调度和准入规则由运行服务负责。
use super::*;
use dogo_harness::runs::{Allocation, JobSpec};
#[derive(Deserialize)]
pub(super) struct Filter {
    before: Option<i64>,
    status: Option<String>,
    project: Option<i64>,
    chat: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MonitorQuery {
    #[serde(default)]
    section: dogo_storage::MonitorSection,
    before: Option<i64>,
}

pub(super) async fn monitor(
    State(state): State<Arc<AppState>>,
    Query(query): Query<MonitorQuery>,
) -> ApiResult {
    let mut data = state
        .with_store(|s| s.monitor(query.section, query.before))
        .map_err(database_error)?;
    data["slots"] = json!(state.runs.slots());
    Ok(Json(data))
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
    data["allocation"] = json!(state.store.allocations().map_err(database_error)?);
    data["slots"] = json!(state.runs.slots());
    Ok(Json(data))
}

pub(super) async fn allocate(
    State(state): State<Arc<AppState>>,
    Json(input): Json<Allocation>,
) -> ApiResult {
    state.runs.allocate(input).map_err(run_error)?;
    Ok(Json(json!({})))
}

pub(super) async fn add(
    State(state): State<Arc<AppState>>,
    Json(spec): Json<JobSpec>,
) -> ApiResult {
    let id = state.runs.schedule(spec).map_err(run_error)?;
    Ok(Json(json!({"id":id})))
}

pub(super) async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.runs.unschedule(id).await.map_err(run_error)?;
    Ok(Json(json!({})))
}
