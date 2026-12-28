//! 内置插件的编译期协议。宿主按插件标识绑定会话端口，保留服务状态和任务所有权。
use axum::{Json, Router, http::StatusCode};
use runs::{ConversationPort, RunError};
use serde_json::{Value, json};
use std::error::Error;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// 明确列出插件能使用的协议类型，不导出 RunService、存储连接或任意工具执行入口。
pub mod runs {
    pub use dogo_harness::runs::{ConversationPort, RunError, RunResult, TextQuery, TextReply};
    pub mod tasks {
        pub use dogo_harness::runs::tasks::{
            PermissionMode, ProjectScope, TaskAccess, TaskRequest,
        };
    }
    pub mod delivery {
        pub use dogo_harness::runs::delivery::{Delivery, SessionPort};
    }
}
pub mod compression {
    pub use dogo_harness::{
        agent::Preferences,
        context::{
            Assembled, Compression, CompressionInput, ContextRequest, Factory, Retry, select,
            visible_record,
        },
        model::ModelRef,
        runs::turn::StepPrompt,
    };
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

pub struct PluginContext<'a> {
    conversations: ConversationPort,
    shutdown: CancellationToken,
    tasks: &'a mut Vec<JoinHandle<()>>,
}

impl<'a> PluginContext<'a> {
    pub fn new(
        conversations: ConversationPort,
        shutdown: &CancellationToken,
        tasks: &'a mut Vec<JoinHandle<()>>,
    ) -> Self {
        Self {
            conversations,
            shutdown: shutdown.child_token(),
            tasks,
        }
    }

    pub fn conversations(&self) -> ConversationPort {
        self.conversations.clone()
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
