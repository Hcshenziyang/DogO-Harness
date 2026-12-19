//! 运行服务只报告失败原因。由调用方决定如何显示、何时重试或映射成 HTTP 响应。
use std::{error::Error, fmt};

pub type RunResult<T> = Result<T, RunError>;

#[derive(Clone, Debug)]
pub enum RunError {
    Invalid(String),
    Conflict(String),
    Missing(String),
    Full,
    Limited,
    Paused,
    Execution(String),
    Internal(String),
}

impl RunError {
    pub(crate) fn invalid(reason: impl ToString) -> Self {
        Self::Invalid(reason.to_string())
    }
    pub(crate) fn conflict(reason: impl ToString) -> Self {
        Self::Conflict(reason.to_string())
    }
    pub(super) fn cancelled() -> Self {
        Self::conflict("回合已停止")
    }

    pub fn agent(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::QueryReturnedNoRows => Self::Missing("助手不存在".into()),
            other => other.into(),
        }
    }

    pub(super) fn execution(error: Box<dyn Error + Send + Sync>) -> Self {
        if error.is::<crate::runtime::turn::Paused>() {
            return Self::Paused;
        }
        if crate::llm::rate_limited(error.as_ref()) {
            return Self::Limited;
        }
        Self::Execution(error.to_string())
    }
}

impl From<rusqlite::Error> for RunError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::QueryReturnedNoRows => Self::Missing("会话不存在".into()),
            rusqlite::Error::SqliteFailure(code, _)
                if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                Self::conflict("会话已更新，请重新打开会话")
            }
            other => Self::Internal(other.to_string()),
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Paused => "已按请求暂停",
            Self::Full => "服务繁忙，消息尚未入队，请稍后重试",
            Self::Limited => "模型服务限流，请稍后重试",
            Self::Invalid(s)
            | Self::Missing(s)
            | Self::Conflict(s)
            | Self::Execution(s)
            | Self::Internal(s) => s,
        })
    }
}
impl Error for RunError {}
