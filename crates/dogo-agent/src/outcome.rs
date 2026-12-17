//! 执行状态描述事实，ToolError 决定由模型纠正还是由宿主中止运行。
use crate::{Error, Result, ToolCall};
use serde_json::json;
use std::{borrow::Cow, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Completed,
    NotExecuted,
    Failed,
    /// 请求可能已生效。是否允许重试由宿主在执行前判定。
    Unknown,
}

impl ToolStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotExecuted => "not_executed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
        }
    }

    /// 实时执行与中断恢复共用同一套模型可见格式。
    pub fn model_output(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Completed => Cow::Borrowed(text),
            status => Cow::Owned(json!({"status": status.as_str(), "error": text}).to_string()),
        }
    }
}

#[derive(Debug)]
pub enum ToolError {
    /// 只通过下方的构造函数创建，防止将成功状态当作错误返回。
    #[non_exhaustive]
    RespondToModel { status: ToolStatus, message: String },
    /// 保留原错误类型，宿主可以 downcast。内部错误不会拼进模型输入。
    Fatal(Error),
}

impl ToolError {
    pub fn not_executed(message: impl Into<String>) -> Self {
        Self::RespondToModel {
            status: ToolStatus::NotExecuted,
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::RespondToModel {
            status: ToolStatus::Failed,
            message: message.into(),
        }
    }

    pub fn unknown(message: impl Into<String>) -> Self {
        Self::RespondToModel {
            status: ToolStatus::Unknown,
            message: message.into(),
        }
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RespondToModel { message, .. } => f.write_str(message),
            Self::Fatal(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for ToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fatal(error) => Some(error.as_ref()),
            Self::RespondToModel { .. } => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ToolOutput {
    pub call_id: String,
    pub status: ToolStatus,
    /// 成功时是工具原文，其他状态是未包装的原因。仅在写入模型历史或恢复记录时编码。
    pub output: String,
}

impl ToolOutput {
    pub fn resolve(
        call: &ToolCall,
        result: std::result::Result<String, ToolError>,
    ) -> Result<Self> {
        match result {
            Ok(text) => Ok(Self::completed(call, text)),
            Err(ToolError::RespondToModel { status, message }) => {
                Ok(Self::new(call, status, message))
            }
            Err(ToolError::Fatal(error)) => Err(error),
        }
    }

    fn new(call: &ToolCall, status: ToolStatus, output: impl Into<String>) -> Self {
        Self {
            call_id: call.call_id.clone(),
            status,
            output: output.into(),
        }
    }

    pub fn completed(call: &ToolCall, text: impl Into<String>) -> Self {
        Self::new(call, ToolStatus::Completed, text)
    }

    pub fn not_executed(call: &ToolCall, reason: impl Into<String>) -> Self {
        Self::new(call, ToolStatus::NotExecuted, reason)
    }

    pub fn failed(call: &ToolCall, reason: impl Into<String>) -> Self {
        Self::new(call, ToolStatus::Failed, reason)
    }

    pub fn unknown(call: &ToolCall, reason: impl Into<String>) -> Self {
        Self::new(call, ToolStatus::Unknown, reason)
    }

    pub fn model_output(&self) -> Cow<'_, str> {
        self.status.model_output(&self.output)
    }
}
