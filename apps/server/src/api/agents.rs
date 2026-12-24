use super::{ApiError, ApiResult, AppState, api_error, database_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use dogo_harness::agent::AgentSettings;
use dogo_harness::agent::{Policy, SettingsExt};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(crate) fn store_error(error: rusqlite::Error) -> ApiError {
    super::run_error(dogo_harness::runs::RunError::agent(error))
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    state.with_store(|store| {
        let agents = store.agents().map_err(store_error)?;
        let default = store.current_default_agent(state.startup_agent_id).map_err(database_error)?;
        let deleted = store.deleted_agent_names().map_err(database_error)?;
        Ok(Json(json!({ "default_agent_id": default, "agents": agents, "deleted_agent_names": deleted })))
    })
}

pub(super) async fn set_default(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> ApiResult {
    state
        .with_store(|store| store.set_default_agent(id))
        .map_err(store_error)?;
    list(State(state)).await
}

pub(super) async fn delete(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state
        .runs
        .delete_agent(id, state.startup_agent_id)
        .await
        .map_err(super::run_error)?;
    list(State(state)).await
}

pub(super) async fn copy(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let source = state
        .with_store(|store| store.agent(id))
        .map_err(store_error)?
        .settings;
    // 只复制配置。记忆、工具权限、执行授权与 MCP 凭据均由新助手独立管理。
    let settings = AgentSettings {
        name: format!("{} 副本", source.name),
        model: source.model,
        instructions: source.instructions,
        preferences: source.preferences,
        memory: String::new(),
        tools: None,
    };
    create(State(state), Json(settings)).await
}

pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let agent = state
        .with_store(|store| store.agent(id))
        .map_err(store_error)?;
    Ok(Json(json!(agent)))
}

pub(crate) fn validate_settings(
    state: &AppState,
    current: Option<i64>,
    settings: &mut AgentSettings,
) -> Result<(), ApiError> {
    if let Some(policy) = settings.tools.as_mut() {
        if !state.runs.managed() || (current.is_none() && policy.revision != 0) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "请在桌面助手设置中配置权限",
            ));
        }
        policy.auto_directory_queries &= policy.run_command;
    }
    // 关闭记忆时，通用助手表单只能更新基础配置。仍由原提交事务检查版本。
    {
        let previous = current
            .map(|id| state.with_store(|store| store.agent(id)))
            .transpose()
            .map_err(store_error)?;
        let previous = previous.map(|agent| agent.settings);
        settings.preferences.personal_notes = previous
            .as_ref()
            .is_some_and(|p| p.preferences.personal_notes);
        settings.preferences.project_notes = previous
            .as_ref()
            .is_some_and(|p| p.preferences.project_notes);
        settings.memory = previous.map(|p| p.memory).unwrap_or_default();
    }
    let preferences = &settings.preferences;
    let members = state
        .with_store(|store| store.agents())
        .map_err(database_error)?;
    for member in preferences
        .teammates
        .iter()
        .flatten()
        .copied()
        .chain(preferences.workflow.iter().filter_map(|s| s.agent_id))
    {
        if Some(member) == current || !members.iter().any(|a| a.id == member) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "请指定其他已有助手参与协作",
            ));
        }
    }
    if preferences.workflow.iter().any(|stage| {
        members.iter().any(|agent| {
            Some(agent.id) == stage.agent_id && !preferences.permits_target(agent.id, &agent.model)
        })
    }) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请在允许委派的固定助手中勾选流程使用的成员",
        ));
    }
    let (choices, _) = state.runs.model.choices();
    if !choices.iter().any(|choice| choice.id == settings.model)
        || preferences
            .temporary_models
            .iter()
            .any(|id| !choices.iter().any(|c| c.id == *id))
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请从全局配置中选择可用的模型",
        ));
    }
    Ok(())
}

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    Json(settings): Json<AgentSettings>,
) -> ApiResult {
    state.runs.model.choices();
    let efforts = state.runs.model.capabilities(settings.model.trim()).0;
    let mut settings = settings
        .validate_capabilities(&efforts)
        .map_err(|reason| api_error(StatusCode::BAD_REQUEST, reason))?;
    validate_settings(&state, None, &mut settings)?;
    let agent = state
        .with_store(|store| store.create_agent(&settings))
        .map_err(store_error)?;
    Ok(Json(json!(agent)))
}

#[derive(Deserialize)]
pub(super) struct AgentUpdate {
    revision: i64,
    #[serde(flatten)]
    settings: AgentSettings,
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(edit): Json<AgentUpdate>,
) -> ApiResult {
    state.runs.model.choices();
    let efforts = state.runs.model.capabilities(edit.settings.model.trim()).0;
    let mut settings = edit
        .settings
        .validate_capabilities(&efforts)
        .map_err(|reason| api_error(StatusCode::BAD_REQUEST, reason))?;
    validate_settings(&state, Some(id), &mut settings)?;
    let agent = state
        .with_store(|store| store.update_agent(id, edit.revision, &settings))
        .map_err(store_error)?
        .ok_or_else(|| {
            api_error(
                StatusCode::CONFLICT,
                "助手设置已更新，请重新打开编辑窗口查看最新内容",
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
