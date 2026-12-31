//! 桌面管道路由。这里负责访问边界、请求分发和协议映射。
//! 回合受理、执行和恢复由 dogo_harness::runs 提供，执行循环无需依赖传输层。

mod agents;
mod automation;
mod conversations;
mod encoding;
mod events;
mod jobs;
mod models;
mod pipe;
pub(crate) mod processes;
mod projects;
mod proposals;
mod regeneration;

mod tool_routes;
mod turns;

use crate::endpoint::Endpoint;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    routing::get,
};
use dogo_harness::runs::{RunError, RunResult, RunService};
pub(crate) use dogo_plugin_api::{ApiError, ApiResult, api_error, run_error};
use dogo_storage::SqliteStore;
use serde::Deserialize;
use serde_json::json;
use std::{error::Error, sync::Arc};

pub(crate) struct AppState {
    pub(crate) startup_agent_id: i64,
    store: SqliteStore,
    pub(crate) runs: Arc<RunService>,
    shutdown: tokio_util::sync::CancellationToken,
    pub(crate) features: crate::plugins::Features,
    pub(crate) automation_ready: std::sync::atomic::AtomicBool,
    plugins: Vec<&'static str>,
}

impl AppState {
    fn ensure_identity(&self, id: i64) -> Result<(), ApiError> {
        if id != self.startup_agent_id {
            return Err(api_error(StatusCode::NOT_FOUND, "执行身份不存在"));
        }
        Ok(())
    }

    /// 保留其他身份的历史可读，不允许借旧会话重新启用该身份及其授权。
    pub(crate) fn ensure_chat_identity(&self, chat: i64) -> RunResult<()> {
        let info = self.with_store(|store| store.info(chat))?;
        if info.default_agent_id != self.startup_agent_id {
            return Err(RunError::Invalid("此会话只可查看历史，请新建会话".into()));
        }
        Ok(())
    }

    /// 独立的 SQLite 操作只获取数据库连接锁。
    pub(crate) fn with_store<T>(&self, operation: impl FnOnce(&SqliteStore) -> T) -> T {
        tokio::task::block_in_place(|| operation(&self.store))
    }
}

/// 桌面管道直接调用进程内路由。
pub(crate) async fn serve(
    endpoint: Endpoint,
    store: SqliteStore,
    runs: Arc<RunService>,
    startup_agent_id: i64,
    features: crate::plugins::Features,
    enabled: Vec<&'static crate::plugins::PluginSpec>,
) -> Result<(), Box<dyn Error>> {
    let state = Arc::new(AppState {
        startup_agent_id,
        store,
        runs,
        shutdown: Default::default(),
        features,
        automation_ready: Default::default(),
        plugins: enabled.iter().map(|plugin| plugin.id).collect(),
    });
    let (app, plugins) =
        crate::plugins::PluginHost::install(&state, routes(), &enabled, state.shutdown.clone())
            .await?;
    let notifier = endpoint
        .events
        .then(|| tokio::spawn(events::notify(state.clone())));
    let result = pipe::serve(app.with_state(state.clone()), &state).await;
    state.shutdown.cancel();
    if let Some(worker) = notifier {
        worker.await?;
    }
    plugins.stop().await;
    state.runs.shutdown().await;
    if let Some(restore) = result? {
        let result = state.store.restore_local(&restore.path);
        restore.reply(result)?;
    }
    Ok(())
}

fn routes() -> Router<Arc<AppState>> {
    // 仅扩大受管会话提交的上限，容纳 8 MiB 图片及 Base64 编码开销。
    let turn_limit = DefaultBodyLimit::max(12 * 1024 * 1024);
    let app = Router::new()
        .route(
            "/api/projects/{id}/workspaces",
            get(projects::workspaces).post(projects::attach),
        )
        .route(
            "/api/projects/{id}/workspaces/{workspace}",
            axum::routing::delete(projects::detach),
        )
        .route("/api/conversations/{id}/runs", get(turns::run_history))
        .route(
            "/api/conversations/{id}/runs/{run}/learning",
            get(turns::learning),
        )
        .route(
            "/api/conversations/{id}/runs/{run}/steps/{step}/result",
            get(turns::step_result),
        )
        .route("/api/projects", get(projects::list).post(projects::create))
        .route(
            "/api/projects/{id}",
            axum::routing::put(projects::rename).delete(projects::delete),
        )
        .route(
            "/api/projects/{id}/default-workspace",
            axum::routing::put(projects::set_default_workspace),
        )
        .route("/api/models", get(agents::models))
        .route(
            "/api/model-capabilities/editor",
            get(models::capability_config_editor),
        )
        .route(
            "/api/model-capabilities/reload",
            axum::routing::post(models::reload_capability_config),
        )
        .route(
            "/api/model-sources",
            get(models::sources).put(models::update_source),
        )
        .route(
            "/api/model-sources/local",
            axum::routing::post(models::scan_local),
        )
        .route(
            "/api/model-sources/cli",
            axum::routing::post(models::rescan_cli),
        )
        .route(
            "/api/capabilities",
            get(|State(state): State<Arc<AppState>>| async move {
                Json(json!({
                    "management": state.runs.managed(),
                    "features": state.features.ids(),
                    "plugins": state.plugins,
                }))
            }),
        )
        .route("/api/agents", get(agents::list))
        .route("/api/agents/{id}", get(agents::get).put(agents::update))
        .route(
            "/api/conversations",
            get(conversations::list).post(conversations::create_conversation),
        )
        .route(
            "/api/conversations/{id}/markdown",
            get(conversations::markdown),
        )
        .route(
            "/api/conversations/{id}/messages",
            get(conversations::history)
                .post(turns::chat)
                .layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}",
            axum::routing::patch(conversations::update_conversation)
                .delete(conversations::delete_conversation),
        )
        .route(
            "/api/conversations/{id}/turns",
            axum::routing::post(turns::enqueue).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}",
            axum::routing::delete(turns::stop_turn),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}/discuss",
            axum::routing::post(turns::discuss).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}/steer",
            axum::routing::post(turns::steer).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}/window",
            axum::routing::post(turns::window).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}/permission",
            axum::routing::post(turns::permission).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/progress",
            get(conversations::progress),
        )
        .nest("/api/agents/{id}", tool_routes::routes())
        .layer(DefaultBodyLimit::max(64 * 1024));
    // 保存时同时传入草稿与原文，各最多 128 KiB，另留 JSON 转义空间。
    app.route(
        "/api/model-capabilities",
        get(models::capability_config)
            .put(models::save_capability_config)
            .layer(DefaultBodyLimit::max(2 * 1024 * 1024)),
    )
    .route(
        "/api/automation",
        get(automation::list)
            .post(automation::add)
            .put(automation::switch),
    )
    .route(
        "/api/automation/{id}",
        axum::routing::delete(automation::remove),
    )
    .route(
        "/api/automation/permissions",
        axum::routing::put(automation::permissions),
    )
    .route(
        "/api/automation/open",
        axum::routing::post(automation::open),
    )
    .route(
        "/api/supervisor/policy",
        get(supervisor_policy).put(update_supervisor_policy),
    )
    .route("/api/supervisor/proposals", get(proposals::list))
    .route(
        "/api/supervisor/proposals/{id}",
        axum::routing::put(proposals::update),
    )
    .route("/api/activity", get(turns::activity))
    .route("/api/conversations/{id}/images/{digest}", get(turns::image))
    .route(
        "/api/conversations/{id}/compare",
        axum::routing::post(regeneration::compare),
    )
    .route(
        "/api/conversations/{id}/branch-summary",
        axum::routing::post(regeneration::summary),
    )
    .route(
        "/api/conversations/{id}/fork",
        axum::routing::post(regeneration::fork),
    )
    .route("/api/tasks/priorities", get(jobs::priorities))
    .route(
        "/api/tasks",
        get(jobs::list).put(jobs::set_project_priority),
    )
    .route(
        "/api/skills",
        get(projects::global_skills).post(projects::change_global_skill),
    )
    .route(
        "/api/model-concurrency",
        get(models::concurrency).put(models::update_concurrency),
    )
    .route("/api/grok", axum::routing::post(models::grok))
    .route(
        "/api/providers/models",
        axum::routing::post(models::discover),
    )
    .route(
        "/api/providers",
        get(models::providers)
            .put(models::update_provider)
            .delete(models::remove_provider),
    )
    .route("/api/projects/{pid}/processes", get(processes::list))
    .route(
        "/api/projects/{pid}/processes/{tid}",
        axum::routing::post(processes::control),
    )
    .route("/api/processes", get(processes::list))
    .route(
        "/api/processes/{tid}",
        axum::routing::post(processes::control),
    )
    .route(
        "/api/agents/{id}/execution",
        get(tool_routes::execution).put(tool_routes::update_execution),
    )
    .route(
        "/api/agents/{id}/execution/{grant}",
        axum::routing::delete(tool_routes::revoke),
    )
    .route(
        "/api/conversations/{id}/runs/{run}/resume",
        axum::routing::post(turns::resume),
    )
    .route(
        "/api/conversations/{id}/runs/{run}/pause",
        axum::routing::post(turns::pause),
    )
    .route(
        "/api/conversations/{id}/runs/{run}/changes",
        get(turns::changes).post(turns::restore_checkpoint),
    )
    .route(
        "/api/projects/{id}/workspaces/{workspace}/skills",
        get(projects::skills).post(projects::change_skill),
    )
    .route(
        "/api/conversations/{id}/turns/{turn}/commands/{command}",
        axum::routing::post(turns::decide_command),
    )
    .layer(DefaultBodyLimit::max(128 * 1024))
}
pub(crate) fn database_error(error: rusqlite::Error) -> ApiError {
    run_error(error.into())
}

/// 桌面只收发开关和版本，不返回个人文档或复盘内容。
async fn supervisor_policy(State(state): State<Arc<AppState>>) -> ApiResult {
    if !state.runs.managed() {
        return Err(api_error(StatusCode::FORBIDDEN, "调度设置仅开放给管理端"));
    }
    let policy = state
        .with_store(|store| store.supervisor_policy())
        .map_err(database_error)?;
    policy_status(policy)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyUpdate {
    version: String,
    #[serde(default, deserialize_with = "policy_flag")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "policy_flag")]
    reflection: Option<bool>,
}

// 允许省略未修改的开关，但显式传入 null 不是有效的布尔值。
fn policy_flag<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

async fn update_supervisor_policy(
    State(state): State<Arc<AppState>>,
    Json(input): Json<PolicyUpdate>,
) -> ApiResult {
    if !state.runs.managed() {
        return Err(api_error(StatusCode::FORBIDDEN, "调度设置仅开放给管理端"));
    }
    if input.version.is_empty() || (input.enabled.is_none() && input.reflection.is_none()) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请提供当前规则版本和要修改的开关。",
        ));
    }
    let policy = state
        .with_store(|store| {
            store.update_supervisor_policy(&input.version, input.enabled, input.reflection)
        })
        .map_err(|msg| api_error(StatusCode::CONFLICT, msg))?;
    policy_status(policy)
}

fn policy_status(policy: serde_json::Value) -> ApiResult {
    Ok(Json(json!({
        "enabled": policy["enabled"],
        "version": policy["version"],
        "reflection": policy["reflection"],
        "warning": policy["error"]
    })))
}
