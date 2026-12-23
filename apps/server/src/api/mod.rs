//! HTTP 与桌面管道共享路由。这里负责访问边界、请求分发和协议映射。
//! 回合受理、执行和恢复由 dogo_harness::runs 提供，执行循环无需依赖传输层。
mod access;
mod agents;
mod conversations;
mod events;
mod jobs;
mod models;
mod pipe;
pub(crate) mod processes;
mod projects;
mod regeneration;

#[cfg(any(feature = "experience", feature = "terminal"))]
pub(crate) use agents::store_error as agent_error;
#[cfg(feature = "experience")]
pub(crate) use agents::validate_settings;
#[cfg(any(feature = "terminal", feature = "memory"))]
pub(crate) use projects::store_error as project_error;
mod tool_routes;
mod turns;

use crate::endpoint::Endpoint;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    middleware,
    routing::get,
};
use dogo_harness::runs::{RunError, RunService};
use dogo_storage::SqliteStore;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{error::Error, net::Ipv4Addr, sync::Arc};
/// 返回给网页的 HTTP 状态码和 JSON 错误正文。
pub(crate) type ApiError = (StatusCode, Json<Value>);
/// 网页 API 处理器的统一返回类型。
pub(crate) type ApiResult = Result<Json<Value>, ApiError>;

pub(crate) struct AppState {
    startup_agent_id: i64,
    store: SqliteStore,
    pub(crate) runs: Arc<RunService>,
    shutdown: tokio_util::sync::CancellationToken,
    pub(crate) features: crate::plugins::Features,
    plugins: Vec<&'static str>,
}

impl AppState {
    /// 独立的 SQLite 操作只获取数据库连接锁。
    pub(crate) fn with_store<T>(&self, operation: impl FnOnce(&SqliteStore) -> T) -> T {
        tokio::task::block_in_place(|| operation(&self.store))
    }
}

/// 桌面管道和独立 HTTP 服务共用路由，桌面模式不监听端口。
pub(crate) async fn serve(
    endpoint: Endpoint,
    store: SqliteStore,
    runs: Arc<RunService>,
    startup_agent_id: i64,
    features: crate::plugins::Features,
    mut enabled: Vec<&'static crate::plugins::PluginSpec>,
) -> Result<(), Box<dyn Error>> {
    let managed = runs.managed();
    if !managed {
        enabled.clear();
    }
    let state = Arc::new(AppState {
        startup_agent_id,
        store,
        runs,
        shutdown: Default::default(),
        features,
        plugins: enabled.iter().map(|plugin| plugin.id).collect(),
    });
    let (app, plugins) = crate::plugins::PluginHost::install(
        &state,
        routes(managed),
        &enabled,
        state.shutdown.clone(),
    )
    .await?;
    let mut restore = None;
    let result = match endpoint {
        Endpoint::Desktop { events, .. } => {
            let notifier = events.then(|| tokio::spawn(events::notify(state.clone())));
            let result = pipe::serve(app.with_state(state.clone()), &state)
                .await
                .map(|path| restore = path);
            state.shutdown.cancel();
            if let Some(worker) = notifier {
                worker.await?;
            }
            result
        }
        Endpoint::Http { port, secret } => serve_http(app, state.clone(), port, secret).await,
    };
    state.shutdown.cancel();
    plugins.stop().await;
    state.runs.shutdown().await;
    if let Some(path) = restore {
        pipe::reply(
            state
                .store
                .restore_local(&path)
                .map(|before| json!({"directory":before})),
        )?;
    }
    result
}

async fn serve_http(
    app: Router<Arc<AppState>>,
    state: Arc<AppState>,
    port: u16,
    secret: Option<String>,
) -> Result<(), Box<dyn Error>> {
    let app = app
        .route("/api/conversations/{id}/events", get(events::stream_chat))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let access = Arc::new(access::LocalAccess::new(port, secret)?);
    let app = app
        .layer(access.cors())
        .layer(middleware::from_fn_with_state(access, access::check));
    println!("DogOHarness HTTP API  http://127.0.0.1:{port}");
    let shutdown = state.shutdown.clone();
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown.cancel();
        })
        .await;

    result?;
    Ok(())
}

fn routes(managed: bool) -> Router<Arc<AppState>> {
    // 仅扩大受管会话提交的上限，容纳 8 MiB 图片及 Base64 编码开销。
    let turn_limit = DefaultBodyLimit::max(if managed { 12 * 1024 * 1024 } else { 64 * 1024 });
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
            "/api/conversations/{id}/turns/{turn}/permission",
            axum::routing::post(turns::permission).layer(turn_limit),
        )
        .route(
            "/api/conversations/{id}/progress",
            get(conversations::progress),
        )
        .nest("/api/agents/{id}", tool_routes::routes())
        .layer(DefaultBodyLimit::max(64 * 1024));
    if managed {
        app.route("/api/activity", get(turns::activity))
            .route("/api/conversations/{id}/images/{digest}", get(turns::image))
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
                get(turns::changes),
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
    } else {
        app
    }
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
