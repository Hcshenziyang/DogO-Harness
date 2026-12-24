//! 桌面管理入口，不向插件或模型提供任意身份投递接口。
use super::*;
use crate::plugins::automation::{self, Plan};

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    state.with_store(|s|{
 let mut enabled=json!({});
 for source in ["*","greeting","scheduler","delegation"] {enabled[source]=json!(s.delivery_enabled(source).map_err(database_error)?);}
 Ok(Json(json!({"available":state.features.scheduler || state.features.greeting,"sources":state.features.ids(),"enabled":enabled,"plans":s.trigger_plans(None).map_err(database_error)?,"recent":s.deliveries(None,None,None).map_err(database_error)?})))
 })
}
pub(super) async fn add(State(state): State<Arc<AppState>>, Json(plan): Json<Plan>) -> ApiResult {
    Ok(Json(json!({"id":plan.save(&state).map_err(run_error)?})))
}
pub(super) async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state
        .with_store(|s| s.remove_trigger(id))
        .map_err(database_error)?;
    Ok(Json(json!({})))
}
#[derive(Deserialize)]
pub(super) struct Switch {
    source: String,
    enabled: bool,
}
pub(super) async fn switch(
    State(state): State<Arc<AppState>>,
    Json(input): Json<Switch>,
) -> ApiResult {
    if !matches!(
        input.source.as_str(),
        "*" | "greeting" | "scheduler" | "delegation"
    ) {
        return Err(api_error(StatusCode::BAD_REQUEST, "来源无效"));
    }
    state
        .with_store(|s| s.switch_delivery(&input.source, input.enabled))
        .map_err(database_error)?;
    Ok(Json(json!({})))
}
#[derive(Deserialize)]
pub(super) struct Open {
    date: String,
}
pub(super) async fn open(State(state): State<Arc<AppState>>, Json(input): Json<Open>) -> ApiResult {
    if input.date.len() != 8 || !input.date.bytes().all(|c| c.is_ascii_digit()) {
        return Err(api_error(StatusCode::BAD_REQUEST, "日期格式应为 yyyyMMdd"));
    }
    automation::opened(&state, &input.date).map_err(run_error)?;
    Ok(Json(json!({})))
}

pub(super) async fn permissions(
    State(state): State<Arc<AppState>>,
    Json(modes): Json<std::collections::HashMap<String, dogo_harness::tools::PermissionMode>>,
) -> ApiResult {
    state.runs.delivery_permissions(modes);
    state
        .automation_ready
        .store(true, std::sync::atomic::Ordering::Release);
    Ok(Json(json!({})))
}
