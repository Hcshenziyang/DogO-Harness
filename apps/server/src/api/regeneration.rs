//! 分支由服务按已保存的提问定位，客户端无法注入历史消息。
use super::*;

pub(super) async fn fork(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<dogo_harness::runs::ForkQuestion>,
) -> ApiResult {
    let info = state.runs.fork_question(id, input).map_err(run_error)?;
    Ok(Json(json!(info)))
}

pub(super) async fn summary(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let text = state.runs.branch_summary(id).await.map_err(run_error)?;
    Ok(Json(json!({"text":text})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Comparison {
    branches: Vec<i64>,
}

pub(super) async fn compare(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<Comparison>,
) -> ApiResult {
    let text = state
        .runs
        .compare_branches(id, &input.branches)
        .await
        .map_err(run_error)?;
    Ok(Json(json!({"text":text})))
}
