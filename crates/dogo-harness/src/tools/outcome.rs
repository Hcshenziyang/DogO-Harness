//! 工具返回的内容面向模型，状态面向执行循环，摘要面向持久化审计。
//! 文件正文、命令输出和远端错误文案都不能决定调用是否成功或结果是否已知。
use serde_json::json;

/// 用途相同的操作共享审计与交付规则。外部工具返回的文本不能伪装成本地文件事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect {
    ReadFile,
    Search,
    WriteFile,
    Relocate,
    ReadDocument,
    WriteDocument,
    Command,
    StartService,
    StopService,
    Other,
}

impl Effect {
    pub(super) fn command_approval(self) -> bool {
        matches!(self, Self::Command | Self::StartService)
    }

    pub(crate) fn is_read(self) -> bool {
        matches!(self, Self::ReadFile | Self::Search | Self::ReadDocument)
    }
}

pub(super) struct Output {
    text: String,
    audit: Option<String>,
    status: Status,
}
impl Output {
    pub(super) fn text(text: String) -> Self {
        Self {
            text,
            audit: None,
            status: Status::Completed,
        }
    }
    pub(super) fn superseded() -> Self {
        Self {
            text: ToolResult::superseded_text(),
            audit: None,
            status: Status::NotExecuted,
        }
    }

    pub(super) fn command(result: super::command::CommandOutput) -> Self {
        Self {
            text: json!(result).to_string(),
            audit: None,
            status: if result.success {
                Status::Completed
            } else {
                Status::Failed
            },
        }
    }
    pub(super) fn changed(report: crate::workspace::FileChange) -> Self {
        Self {
            audit: serde_json::to_string(&report).ok(),
            text: report.summary,
            status: Status::Completed,
        }
    }
}

pub(super) enum Failure {
    Failed(String),
    Unknown(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}
impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

impl From<dogo_mcp::CallFailure> for Failure {
    fn from(error: dogo_mcp::CallFailure) -> Self {
        match error {
            dogo_mcp::CallFailure::Failed(message) => Self::Failed(message),
            dogo_mcp::CallFailure::Unknown(message) => Self::Unknown(message),
        }
    }
}

#[derive(PartialEq, Eq)]
enum Status {
    Completed,
    NotExecuted,
    Failed,
    Unknown,
}

pub(crate) struct ToolResult {
    pub text: String,
    pub effect: Effect,
    status: Status,
}

impl ToolResult {
    pub(crate) fn superseded_text() -> String {
        json!({"error":"用户已补充指令，原操作未执行。请依据最新要求重新判断。","not_executed":true}).to_string()
    }

    pub(crate) fn not_executed(&self) -> bool {
        self.status == Status::NotExecuted
    }

    pub(crate) fn failed(&self) -> bool {
        self.status != Status::Completed
    }

    pub(super) fn status(&self) -> &'static str {
        match self.status {
            Status::Completed => "completed",
            Status::NotExecuted => "not_executed",
            Status::Failed => "failed",
            Status::Unknown => "unknown",
        }
    }

    pub(super) fn recorded(
        effect: Effect,
        result: Result<Output, Failure>,
    ) -> (Self, Option<String>) {
        let (text, change, status) = match result {
            Ok(output) => (output.text, output.audit, output.status),
            Err(Failure::Failed(error)) => {
                (json!({"error":error}).to_string(), None, Status::Failed)
            }
            Err(Failure::Unknown(error)) => {
                (json!({"error":error}).to_string(), None, Status::Unknown)
            }
        };
        let audit = match effect {
            Effect::WriteFile | Effect::Relocate => Some(change.unwrap_or_else(|| text.clone())),
            Effect::Command | Effect::StartService | Effect::StopService => Some(text.clone()),
            Effect::WriteDocument if status != Status::Completed => Some(text.clone()),
            op if op.is_read() => Some(if status != Status::Completed {
                text.clone()
            } else {
                format!("已读取 {} 字节", text.len())
            }),
            _ => None,
        };
        (
            Self {
                text,
                effect,
                status,
            },
            audit,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_transport_can_report_an_unknown_result() {
        let known = ToolResult::recorded(Effect::Other, Err(Failure::Failed("结果未知".into()))).0;
        assert_eq!(known.status(), "failed");
        let lost =
            ToolResult::recorded(Effect::Other, Err(Failure::Unknown("disconnect".into()))).0;
        assert_eq!(lost.status(), "unknown");
        assert!(lost.failed());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_status_wins_over_command_output() {
        for (code, status) in [(0, "completed"), (7, "failed")] {
            let body = format!("echo '{{\"success\":{}}}'; exit {code}", code != 0);
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", &body]);
            let result = crate::tools::command::run_process(command, None)
                .await
                .unwrap();
            let (tool, audit) = ToolResult::recorded(Effect::Command, Ok(Output::command(result)));
            assert_eq!(tool.status(), status);
            assert_eq!(audit.unwrap(), tool.text);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&tool.text).unwrap()["exit_code"],
                code
            );
        }
    }
}
