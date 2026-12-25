//! 桌面管道路由。这里负责访问边界、请求分发和协议映射。
//! 回合受理、执行和恢复由 dogo_harness::runs 提供，执行循环无需依赖传输层。

mod agents;
mod automation;
mod conversations;
mod events;
mod jobs;
mod models;
mod pipe;
pub(crate) mod processes;
mod projects;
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
use dogo_harness::runs::{RunError, RunService};
use dogo_storage::SqliteStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{error::Error, sync::Arc};
/// 返回给桌面客户端的 HTTP 状态码和 JSON 错误正文。
pub(crate) type ApiError = (StatusCode, Json<Value>);
/// 桌面客户端 API 处理器的统一返回类型。
pub(crate) type ApiResult = Result<Json<Value>, ApiError>;

pub(crate) struct AppState {
    startup_agent_id: i64,
    store: SqliteStore,
    pub(crate) runs: Arc<RunService>,
    shutdown: tokio_util::sync::CancellationToken,
    pub(crate) features: crate::plugins::Features,
    pub(crate) automation_ready: std::sync::atomic::AtomicBool,
    plugins: Vec<&'static str>,
}

impl AppState {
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
    if let Some(path) = result? {
        pipe::reply(
            state
                .store
                .restore_local(&path)
                .map(|before| json!({"directory":before})),
        )?;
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
        .route("/api/agents", get(agents::list).post(agents::create))
        .route(
            "/api/agents/{id}",
            get(agents::get).put(agents::update).delete(agents::delete),
        )
        .route(
            "/api/agents/{id}/default",
            axum::routing::put(agents::set_default),
        )
        .route("/api/agents/{id}/copy", axum::routing::post(agents::copy))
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
    .route(
        "/api/tasks",
        get(jobs::list).put(jobs::set_project_priority),
    )
    .route(
        "/api/skills",
        get(projects::global_skills).post(projects::change_global_skill),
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
        "/api/conversations/{id}/runs/{run}/graph",
        get(turns::graph_view),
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
        "/api/conversations/{id}/runs/{run}/proposals",
        get(turns::proposals),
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
/// 将错误说明包装成前端统一读取的 `error` 字段。
pub(crate) fn api_error(status: StatusCode, error: impl ToString) -> ApiError {
    (status, Json(json!({ "error": error.to_string() })))
}

pub(crate) fn database_error(error: rusqlite::Error) -> ApiError {
    run_error(error.into())
}

pub(crate) fn run_error(error: RunError) -> ApiError {
    let status = match error {
        RunError::Invalid(_) => StatusCode::BAD_REQUEST,
        RunError::Missing(_) => StatusCode::NOT_FOUND,
        RunError::Conflict(_) | RunError::Paused => StatusCode::CONFLICT,
        RunError::Full => StatusCode::SERVICE_UNAVAILABLE,
        RunError::Limited => StatusCode::TOO_MANY_REQUESTS,
        RunError::Execution(_) => StatusCode::BAD_GATEWAY,
        RunError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    api_error(status, error)
}
