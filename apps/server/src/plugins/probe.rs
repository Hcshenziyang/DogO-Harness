//! 测试专用插件。验证注册、路由、后台任务和退出清理，不进入产品功能清单。
use super::{PluginHost, PluginRouter, PluginSpec};
use crate::api::AppState;
use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio_util::sync::CancellationToken;

static STARTED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);

pub(super) const SPEC: PluginSpec = PluginSpec {
    id: "probe",
    depends_on: &[],
    install: Some(install),
    compression: None,
};

fn install(
    state: &Arc<AppState>,
    host: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    host.tasks.push(start(state.clone(), host.shutdown.clone()));
    Ok(Router::new().route("/api/plugins/probe", get(status)))
}

async fn status(State(_state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "id": "probe",
        "started": STARTED.load(Ordering::SeqCst),
        "ticks": TICKS.load(Ordering::SeqCst),
    }))
}

fn start(_state: Arc<AppState>, shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
    STARTED.store(true, Ordering::SeqCst);
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => {
                    TICKS.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        STARTED.store(false, Ordering::SeqCst);
    })
}
