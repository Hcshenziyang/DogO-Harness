use super::{ApiError, ApiResult, AppState, api_error, database_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use dogo_harness::agent::AgentSettings;
use dogo_harness::agent::{Policy, SettingsExt};
use dogo_harness::model::ModelRef;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(super) fn store_error(error: rusqlite::Error) -> ApiError {
    super::run_error(dogo_harness::runs::RunError::agent(error))
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    let agents = state
        .with_store(|store| store.agents())
        .map_err(store_error)?;
    Ok(Json(
        json!({ "default_agent_id": state.default_agent_id, "agents": agents }),
    ))
}

pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let agent = state
        .with_store(|store| store.agent(id))
        .map_err(store_error)?;
    Ok(Json(json!(agent)))
}

fn validate_settings(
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
            "请在协作流程中手动勾选命令行助手",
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
    let mut settings = settings
        .validate()
        .map_err(|reason| api_error(StatusCode::BAD_REQUEST, reason))?;
    validate_settings(&state, None, &mut settings)?;
    let agent = state
        .with_store(|store| store.create_agent(&settings))
        .map_err(store_error)?;
    Ok(Json(json!(agent)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Promotion {
    name: String,
    revision: i64,
}

/// Only the local management API may materialize a completed role. Rebuild its
/// settings from the recorded profile, never from the transcript or caller.
pub(super) async fn promote(
    State(state): State<Arc<AppState>>,
    Path((chat, run, node)): Path<(i64, i64, i64)>,
    Json(input): Json<Promotion>,
) -> ApiResult {
    super::require_feature(&state, "experience")?;
    let invalid = || {
        api_error(
            StatusCode::CONFLICT,
            "请选择已完成的临时助手，或刷新协作详情",
        )
    };
    let graph = state
        .with_store(|s| s.graph_view(chat, run))
        .map_err(database_error)?;
    let item = graph["nodes"]
        .as_array()
        .and_then(|list| {
            list.iter().find(|n| {
                n["id"] == node && n["status"] == "completed" && n["revision"] == input.revision
            })
        })
        .ok_or_else(invalid)?;
    let role = item["stage"]["temporary"]["role"]
        .as_str()
        .ok_or_else(invalid)?;
    let skills: std::collections::BTreeSet<String> =
        serde_json::from_value(item["skills"].clone()).map_err(|_| invalid())?;
    let mut settings = AgentSettings {
        name: input.name,
        model: item["model"].as_str().ok_or_else(invalid)?.into(),
        memory: String::new(),
        instructions: String::new(),
        tools: None,
        preferences: dogo_harness::agent::Preferences {
            role: role.to_owned(),
            skill_mode: if skills.is_empty() {
                dogo_harness::agent::SkillMode::Off
            } else {
                dogo_harness::agent::SkillMode::Pinned
            },
            skills,
            ..Default::default()
        },
    }
    .validate()
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    validate_settings(&state, None, &mut settings)?;
    let agent = state
        .with_store(|s| s.insert_agent(&settings, Some((chat, run, node, input.revision))))
        .map_err(store_error)?;
    state.runs.notify_changed(chat, run);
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
    let mut settings = edit
        .settings
        .validate()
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
        .map(|m| json!({"id":m.id,"label":m.label,"efforts":ModelRef::parse(&m.id).efforts()}))
        .collect();
    Ok(Json(json!({"models":models,"warning":warning})))
}
