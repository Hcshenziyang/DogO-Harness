//! 供应商与用量接口。修改连接必须与新回合入队互斥。
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GrokInput {
    action: String,
    client_id: Option<String>,
}

pub(super) async fn grok(
    State(state): State<Arc<AppState>>,
    Json(input): Json<GrokInput>,
) -> ApiResult {
    let auth = &state.runs.model.grok;
    match input.action.as_str() {
        "login" => auth.start(input.client_id.unwrap_or_default()).await,
        "poll" => auth.poll().await,
        "cancel" => auth.disconnect(false).await,
        "logout" => auth.disconnect(true).await,
        _ => Err("未知操作".into()),
    }
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}
pub(super) async fn usage(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .with_store(|s| s.usage())
        .map(Json)
        .map_err(database_error)
}
pub(super) async fn providers(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.runs.model.providers()))
}
pub(super) async fn update_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::config::Provider>,
) -> ApiResult {
    state
        .runs
        .change_provider(input, false)
        .map(Json)
        .map_err(run_error)
}
pub(super) async fn remove_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::config::Provider>,
) -> ApiResult {
    state
        .runs
        .change_provider(input, true)
        .map(Json)
        .map_err(run_error)
}
