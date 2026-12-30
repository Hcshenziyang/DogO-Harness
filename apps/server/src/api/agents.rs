use super::{ApiError, ApiResult, AppState, api_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use dogo_harness::agent::{AgentSettings, Preferences, SettingsExt, ToolPolicy};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(crate) fn store_error(error: rusqlite::Error) -> ApiError {
    super::run_error(dogo_harness::runs::RunError::agent(error))
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    let id = state.startup_agent_id;
    let agent = state
        .with_store(|store| store.agent(id))
        .map_err(store_error)?;
    Ok(Json(json!({
        "default_agent_id": id,
        "agents": [{"id":id,"name":"DogO","model":agent.settings.model}]
    })))
}

pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.ensure_identity(id)?;
    let profile = state
        .with_store(|store| store.agent(id))
        .map_err(store_error)?;
    Ok(Json(json!(profile)))
}

fn validate_settings(state: &AppState, settings: &mut AgentSettings) -> Result<(), ApiError> {
    if let Some(policy) = settings.tools.as_mut() {
        if !state.runs.managed() {
            return Err(api_error(StatusCode::BAD_REQUEST, "请在桌面设置中配置权限"));
        }
        super::tool_routes::validate_search(state, policy)?;
        super::tool_routes::normalize_policy(policy);
    }
    if !state
        .runs
        .model
        .choices()
        .0
        .iter()
        .any(|choice| choice.id == settings.model)
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请从全局配置中选择可用的模型",
        ));
    }
    // 记忆由独立入口管理，更新模型或工具不能覆盖记忆。仍由写入事务检查版本。
    let previous = state
        .with_store(|store| store.agent(state.startup_agent_id))
        .map_err(store_error)?
        .settings;
    settings.memory = previous.memory;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AgentUpdate {
    id: Option<i64>,
    revision: i64,
    model: String,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    memory: String,
    #[serde(default)]
    preferences: Preferences,
    tools: Option<ToolPolicy>,
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(edit): Json<AgentUpdate>,
) -> ApiResult {
    state.ensure_identity(id)?;
    if edit.id.is_some_and(|body_id| body_id != id) {
        return Err(api_error(StatusCode::BAD_REQUEST, "设置与当前执行身份不符"));
    }
    state.runs.model.choices();
    let efforts = state.runs.model.capabilities(edit.model.trim()).0;
    let mut settings = AgentSettings {
        model: edit.model,
        instructions: edit.instructions,
        memory: edit.memory,
        preferences: edit.preferences,
        tools: edit.tools,
    }
    .validate_capabilities(&efforts)
    .map_err(|reason| api_error(StatusCode::BAD_REQUEST, reason))?;
    validate_settings(&state, &mut settings)?;
    let agent = state
        .runs
        .update_agent_settings(id, edit.revision, &settings)
        .map_err(store_error)?
        .ok_or_else(|| {
            api_error(
                StatusCode::CONFLICT,
                "执行设置已更新，请重新打开编辑窗口查看最新内容",
            )
        })?;
    Ok(Json(json!(agent)))
}

pub(super) async fn models(State(state): State<Arc<AppState>>) -> ApiResult {
    let (choices, warning) = state.runs.model.choices();
    let models: Vec<_> = choices
        .into_iter()
        .map(|m| {
            let (efforts, default_effort) = state.runs.model.capabilities(&m.id);
            json!({
                "id":m.id, "label":m.label, "name":m.name,
                "source":m.source, "source_id":m.source_id,
                "efforts":efforts,
                "default_effort":default_effort,
                "image_mode":state.runs.image_mode(&m.id)
            })
        })
        .collect();
    Ok(Json(json!({"models":models,"warning":warning})))
}
