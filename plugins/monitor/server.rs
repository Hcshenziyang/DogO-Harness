//! 只读跨会话汇总。审批、写回和任务控制仍由所属会话负责。
use crate::api::{ApiError, AppState, run_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{Query, State},
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "monitor",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new().route("/api/monitor", get(monitor)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorQuery {
    #[serde(default)]
    section: dogo_storage::MonitorSection,
    before: Option<i64>,
}

async fn monitor(
    State(state): State<Arc<AppState>>,
    Query(query): Query<MonitorQuery>,
) -> Result<Json<Value>, ApiError> {
    let mut data = state
        .with_store(|s| s.monitor(query.section, query.before))
        .map_err(|err| run_error(err.into()))?;
    data["slots"] = json!(state.runs.slots());
    Ok(Json(data))
}
