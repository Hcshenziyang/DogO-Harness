//! 只有挂载协作插件的管理端可以编辑任务图。
#[path = "runtime/mod.rs"]
pub(crate) mod runtime;

use crate::api::{ApiResult, AppState, run_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, State},
    routing::post,
};
use dogo_harness::{
    agent::Policy,
    runs::{RunError, RunResult},
};
use dogo_storage::GraphAction;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "collaboration",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route(
            "/api/conversations/{id}/runs/{run}/graph",
            post(graph_action),
        )
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

async fn graph_action(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<GraphAction>,
) -> ApiResult {
    let policy = state.runs.require_workflow().map_err(run_error)?;
    let view = state
        .with_store(|store| -> RunResult<serde_json::Value> {
            if let Some(stage) = &input.stage {
                policy
                    .validate_stage(stage)
                    .map_err(|reason| RunError::Invalid(reason.into()))?;
                let lead = store
                    .run_agent(chat, run)?
                    .ok_or_else(|| RunError::Missing("无此任务".into()))?;
                let agent = store.agent(lead)?;
                let prefs = &agent.settings.preferences;
                prefs
                    .validate_stage(stage)
                    .map_err(|reason| RunError::Invalid(reason.into()))?;
                if stage.agent_id.is_some_and(|id| {
                    id == lead
                        || !store
                            .agent(id)
                            .is_ok_and(|a| prefs.permits_target(id, &a.settings.model))
                }) {
                    return Err(RunError::Invalid("助手未授权或任务内容不合法".into()));
                }
            }
            if !store.graph_action(chat, run, input)? {
                return Err(RunError::Conflict(
                    "任务状态已变化或依赖无效，请刷新后核对".into(),
                ));
            }
            Ok(store.graph_view(chat, run)?)
        })
        .map_err(run_error)?;
    state.runs.notify_changed(chat, run);
    Ok(Json(view))
}
