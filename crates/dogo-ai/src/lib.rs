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
#[cfg(feature = "http")]
pub use responses::ResponseFailure;

pub use message::{Message, ToolCall, assistant_text, user_content};
pub use usage::{Completion, Pricing, encoded_len};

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

/// 判断服务端是否拒绝当前输入窗口。HTTP 与流式错误共用，不把拒窗误作输出截断。
pub fn context_rejected(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context_window_exceeded",
        "context_limit_exceeded",
        "context_length_error",
        "input_too_long",
        "prompt_too_long",
        "context length exceeded",
        "context window exceeded",
        "maximum context length",
        "exceeds the context window",
        "exceeds the context length",
        "would exceed the context window",
        "exceeds the model's context window",
        "exceeds the available context size",
        "prompt is too long",
        "prompt too long",
        "input is too long",
        "too many input tokens",
        "memory guard aborted this request mid-prefill",
        "process memory limit exceeded",
        "超出上下文窗口",
        "超过上下文长度",
    ]
    .iter()
    .any(|pattern| reason.contains(pattern))
}

/// 只检查明确的错误字段，避免将普通正文里的同名代码当成拒窗信号。
#[cfg(feature = "http")]
fn is_context_error(error: &Value) -> bool {
    let fields = [
        error,
        &error["code"],
        &error["type"],
        &error["message"],
        &error["reason"],
    ];
    fields
        .into_iter()
        .filter_map(Value::as_str)
        .any(context_rejected)
}

#[cfg(feature = "http")]
fn check_context_error(error: &Value) -> Result<()> {
    if is_context_error(error) {
        return Err("context_length_exceeded".into());
    }
    Ok(())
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
