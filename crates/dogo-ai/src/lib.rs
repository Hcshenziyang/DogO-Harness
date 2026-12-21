//! 模型调用契约与协议。宿主选择连接和凭据，库不读取环境或用户目录。
//! 默认只编译消息与模型接口，启用 http 后可直接使用两种兼容协议。
mod message;
mod usage;

#[cfg(feature = "http")]
mod chat;
#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "http")]
mod responses;

pub use message::{Message, ToolCall, assistant_text, user_content};
pub use usage::{Completion, Pricing};

use serde_json::Value;
use std::{borrow::Cow, future::Future};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Result<T> = std::result::Result<T, Error>;

/// 只接收新增的可见正文。调用方负责隔离每个请求的输出，已产生正文时不可静默重试。
pub trait TextSink: Sync {
    fn push(&self, delta: &str);
    fn has_output(&self) -> bool;
}

impl TextSink for std::sync::Mutex<String> {
    fn push(&self, delta: &str) {
        self.lock().unwrap().push_str(delta);
    }
    fn has_output(&self) -> bool {
        !self.lock().unwrap().is_empty()
    }
}

/// 一次推理的完整输入。普通调用借用历史，宿主也可交出裁剪后的临时副本。
#[derive(Default)]
pub struct ModelInput<'a> {
    pub model: &'a str,
    pub instructions: Cow<'a, str>,
    pub input: Cow<'a, [Message]>,
    pub tools: Cow<'a, [Value]>,
    pub effort: &'a str,
    pub partial: Option<&'a dyn TextSink>,
}

/// 一个模型只完成一次推理。循环、授权与工具执行由调用方控制。
pub trait Model: Sync {
    fn complete(&self, input: ModelInput<'_>) -> impl Future<Output = Result<Completion>> + Send;
}

impl<M: Model> Model for &M {
    async fn complete(&self, input: ModelInput<'_>) -> Result<Completion> {
        (**self).complete(input).await
    }
}

/// 这两种响应都没有发出本步的工具调用。网络错误或工具结果未知不属于此类。
#[derive(Debug)]
pub enum IncompleteReply {
    Truncated,
    Empty,
}

impl std::fmt::Display for IncompleteReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Truncated => "模型响应未完成：length",
            Self::Empty => "模型没有返回正文或工具调用",
        })
    }
}

impl std::error::Error for IncompleteReply {}
