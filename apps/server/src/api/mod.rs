//! HTTP 与桌面管道共享路由。这里负责访问边界、请求分发和协议映射。
//! 回合受理、执行和恢复由 dogo_harness::runs 提供，执行循环无需依赖传输层。
mod access;
mod agents;
mod conversations;
mod events;
mod jobs;
mod models;
mod pipe;
mod projects;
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
type ApiResult = Result<Json<Value>, ApiError>;

pub(crate) struct AppState {
    default_agent_id: i64,
    store: SqliteStore,
    pub(crate) runs: Arc<RunService>,
    shutdown: tokio_util::sync::CancellationToken,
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
    default_agent_id: i64,
) -> Result<(), Box<dyn Error>> {
    let managed = runs.managed();
    let requested = crate::plugins::requested_plugins()?;
    let enabled = crate::plugins::assemble(runs.features(), &requested)?;
    let state = Arc::new(AppState {
        default_agent_id,
        store,
        runs,
        shutdown: Default::default(),
        plugins: enabled.iter().map(|plugin| plugin.id).collect(),
    });
    let app = if managed {
        crate::plugins::mount(routes(true), &enabled)
    } else {
        routes(false)
    };
    let plugins =
        crate::plugins::PluginHost::start(state.clone(), &enabled, state.shutdown.clone());
    let result = match endpoint {
        Endpoint::Desktop { events, .. } => {
            let notifier = events.then(|| tokio::spawn(events::notify(state.clone())));
            let result = pipe::serve(app.with_state(state.clone())).await;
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

fn require_feature(state: &AppState, id: &str) -> Result<(), ApiError> {
    state.runs.require_feature(id).map_err(run_error)
}

fn routes(managed: bool) -> Router<Arc<AppState>> {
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
        .route("/api/models", get(agents::models))
        .route(
            "/api/capabilities",
            get(|State(state): State<Arc<AppState>>| async move {
                Json(json!({
                    "management": state.runs.managed(),
                    "features": crate::plugins::advertised_features(state.runs.features()),
                    "plugins": state.plugins,
                }))
            }),
        )
        .route("/api/agents", get(agents::list).post(agents::create))
        .route("/api/agents/{id}", get(agents::get).put(agents::update))
        .route(
            "/api/conversations",
            get(conversations::list).post(conversations::create_conversation),
        )
        .route(
            "/api/conversations/{id}/messages",
            get(conversations::history).post(turns::chat),
        )
        .route(
            "/api/conversations/{id}",
            axum::routing::patch(conversations::update_conversation)
                .delete(conversations::delete_conversation),
        )
        .route(
            "/api/conversations/{id}/turns",
            axum::routing::post(turns::enqueue),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}",
            axum::routing::delete(turns::stop_turn),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}/steer",
            axum::routing::post(turns::steer),
        )
        .route(
            "/api/conversations/{id}/progress",
            get(conversations::progress),
        )
        .nest("/api/agents/{id}", tool_routes::routes())
        .layer(DefaultBodyLimit::max(64 * 1024));
    if managed {
        app.route("/api/activity", get(turns::activity))
            .route("/api/monitor", get(jobs::monitor))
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
            .route(
                "/api/projects/{pid}/notes",
                get(projects::notes).put(projects::save_notes),
            )
            .route(
                "/api/projects/{pid}/terminals",
                get(projects::terminals).post(projects::launch),
            )
            .route(
                "/api/projects/{pid}/terminals/{tid}",
                axum::routing::post(projects::terminal_action),
            )
            .route(
                "/api/terminals",
                get(projects::terminals).post(projects::launch),
            )
            .route(
                "/api/terminals/{tid}",
                axum::routing::post(projects::terminal_action),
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
                "/api/conversations/{id}/runs/{run}/skill",
                get(projects::extract_skill),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/graph",
                get(turns::graph_view).post(turns::graph_action),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/graph/{node}/promote",
                axum::routing::post(agents::promote),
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
                get(turns::changes).post(turns::select_changes),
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
fn api_error(status: StatusCode, error: impl ToString) -> ApiError {
    (status, Json(json!({ "error": error.to_string() })))
}

fn database_error(error: rusqlite::Error) -> ApiError {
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
