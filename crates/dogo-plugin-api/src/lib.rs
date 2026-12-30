//! 内置插件的编译期协议。宿主保留服务状态和后台任务所有权。
use axum::{Json, Router, http::StatusCode};
use runs::RunError;
use serde_json::{Value, json};
use std::error::Error;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 明确列出插件能使用的协议类型，不导出 RunService、存储连接或任意工具执行入口。
pub mod runs {
    pub use dogo_harness::runs::{RunError, RunResult};
    pub mod delivery {
        pub use dogo_harness::runs::delivery::{Delivery, SessionPort};
    }
}
pub mod compression {
    pub use dogo_harness::context::{Compression, CompressionInput, Factory, visible_record};
}

pub type PluginRouter = Router;
pub type Install = fn(&mut PluginContext<'_>) -> Result<PluginRouter, Box<dyn Error>>;

#[derive(Clone, Copy)]
pub struct PluginSpec {
    pub id: &'static str,
    pub depends_on: &'static [&'static str],
    pub install: Option<Install>,
    pub compression: Option<compression::Factory>,
}

impl PluginSpec {
    pub const fn trigger(id: &'static str) -> Self {
        Self {
            id,
            depends_on: &[],
            install: None,
            compression: None,
        }
    }
}

/// 仅同步插件可获得此接口。不提供对话、查询、文件及工具执行权。
pub trait KnowledgePort: Send + Sync {
    fn items(&self) -> Result<Value, SyncUnavailable>;
    fn summary(&self) -> Result<Value, SyncUnavailable>;
    fn bind(&self, device: Option<&str>) -> Result<(), SyncUnavailable>;
    fn configure(&self, enabled: bool, projects: &Value) -> Result<(), SyncUnavailable>;
    fn dirty(&self) -> Result<bool, SyncUnavailable>;
    fn batch(&self, device: &str) -> Result<Value, SyncUnavailable>;
    fn accept(&self, device: &str, batch: &Value, page: &Value) -> Result<(), SyncUnavailable>;
}
#[derive(Debug)]
pub struct SyncUnavailable;
pub type KnowledgeHandle = std::sync::Arc<dyn KnowledgePort>;

pub struct PluginContext<'a> {
    shutdown: CancellationToken,
    tasks: &'a mut Vec<JoinHandle<()>>,
    knowledge: Option<KnowledgeHandle>,
}

impl<'a> PluginContext<'a> {
    pub fn new(shutdown: &CancellationToken, tasks: &'a mut Vec<JoinHandle<()>>) -> Self {
        Self {
            shutdown: shutdown.child_token(),
            tasks,
            knowledge: None,
        }
    }

    pub fn enable_knowledge(&mut self, port: KnowledgeHandle) {
        self.knowledge = Some(port);
    }
    pub fn knowledge(&self) -> Option<KnowledgeHandle> {
        self.knowledge.clone()
    }

    pub fn shutdown(&self) -> CancellationToken {
        self.shutdown.clone()
    }
    pub fn track(&mut self, task: JoinHandle<()>) {
        self.tasks.push(task);
    }
}

pub type ApiError = (StatusCode, Json<Value>);
pub type ApiResult = Result<Json<Value>, ApiError>;

/// 将错误说明包装成前端统一读取的 `error` 字段。
pub fn api_error(status: StatusCode, error: impl ToString) -> ApiError {
    (status, Json(json!({ "error": error.to_string() })))
}

pub fn run_error(error: RunError) -> ApiError {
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
