//! 计划任务插件。触发后走正常运行入口；查询和项目优先级仍由宿主提供。
use crate::api::{AppState, run_error};
use crate::plugins::PluginSpec;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{delete, post},
};
use dogo_harness::runs::JobSpec;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const SPEC: PluginSpec = PluginSpec {
    id: "scheduler",
    depends_on: &[],
    routes: mount,
    start,
};

fn mount(router: Router<Arc<AppState>>) -> Router<Arc<AppState>> {
    router
        .route("/api/tasks", post(add))
        .route("/api/tasks/{job}", delete(remove))
}

async fn add(
    State(state): State<Arc<AppState>>,
    Json(spec): Json<JobSpec>,
) -> Result<Json<Value>, crate::api::ApiError> {
    if !state.runs.features().scheduler {
        return Err(run_error(dogo_harness::runs::RunError::Invalid(
            "功能 scheduler 已关闭，请启用后重启服务".into(),
        )));
    }
    let id = state.runs.schedule(spec).map_err(run_error)?;
    Ok(Json(json!({"id": id})))
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, crate::api::ApiError> {
    if !state.runs.features().scheduler {
        return Err(run_error(dogo_harness::runs::RunError::Invalid(
            "功能 scheduler 已关闭，请启用后重启服务".into(),
        )));
    }
    state.runs.unschedule(id).await.map_err(run_error)?;
    Ok(Json(json!({})))
}

fn start(state: Arc<AppState>, shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if state.runs.managed() && state.runs.features().scheduler {
            state.runs.clone().scheduler(shutdown).await;
        } else {
            shutdown.cancelled().await;
        }
    })
}
