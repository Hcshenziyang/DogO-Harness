//! 工具返回的内容面向模型，状态面向执行循环，摘要面向持久化审计。
//! 文件正文、命令输出和远端错误文案都不能决定调用是否成功或结果是否已知。
use dogo_agent::{ToolCall, ToolError, ToolOutput, ToolStatus};
use serde_json::json;

/// 用途相同的操作共享审计与交付规则。外部工具返回的文本不能伪装成本地文件事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    ReadFile,
    Search,
    WebSearch,
    WriteFile,
    Relocate,
    ReadDocument,
    ReadImage,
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
        matches!(
            self,
            Self::ReadFile | Self::WebSearch | Self::Search | Self::ReadDocument | Self::ReadImage
        )
    }
}

/// 只有具体执行器知道怎样提取命令退出码、文件变更预览和远端错误。
pub(super) enum Output {
    Text(String),
    WebResults(serde_json::Value),
    Command(super::command::CommandOutput),
    Changed(crate::workspace::FileChange),
}

pub(super) fn fatal(error: impl Into<dogo_agent::Error>) -> ToolError {
    ToolError::Fatal(error.into())
}

pub(super) fn mcp_error(error: dogo_mcp::CallFailure) -> ToolError {
    match error {
        dogo_mcp::CallFailure::NotExecuted(message) => ToolError::not_executed(message),
        dogo_mcp::CallFailure::Failed(message) => ToolError::failed(message),
        dogo_mcp::CallFailure::Unknown(message) => ToolError::unknown(message),
    }
}

pub struct ToolResult {
    pub output: ToolOutput,
    pub effect: Effect,
}

impl ToolResult {
    /// 审计保留原始退出码与变更预览，给模型的消息统一由 dogo-agent 编码。
    pub(super) fn recorded(
        call: &ToolCall,
        effect: Effect,
        result: Result<Output, ToolError>,
    ) -> dogo_agent::Result<(Self, Option<String>)> {
        let mut audit = None;
        let text = result.and_then(|value| match value {
            Output::Text(text) => Ok(text),
            Output::WebResults(data) => {
                let count = data["results"].as_array().map_or(0, Vec::len);
                audit = Some(format!("联网搜索返回 {count} 条结果"));
                Ok(data.to_string())
            }
            Output::Changed(report) => {
                audit = Some(json!(report).to_string());
                Ok(report.summary)
            }
            Output::Command(result) => {
                let body = json!(result).to_string();
                audit = Some(body.clone());
                if result.success {
                    Ok(body)
                } else {
                    Err(ToolError::failed(body))
                }
            }
        });
        let output = ToolOutput::resolve(call, text)?;
        let completed = output.status == ToolStatus::Completed;
        let audit = audit.or_else(|| match effect {
            Effect::WriteFile
            | Effect::Relocate
            | Effect::Command
            | Effect::StartService
            | Effect::StopService => Some(output.model_output().into_owned()),
            op if op.is_read() => Some(if completed {
                format!("已读取 {} 字节", output.output.len())
            } else {
                output.model_output().into_owned()
            }),
            _ => None,
        });
        Ok((Self { output, effect }, audit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call() -> ToolCall {
        ToolCall {
            call_id: "id".into(),
            name: "test".into(),
            arguments: "{}".into(),
            status: None,
        }
    }

    #[test]
    fn only_the_transport_can_report_an_unknown_result() {
        let known = ToolResult::recorded(
            &call(),
            Effect::Other,
            Err(mcp_error(dogo_mcp::CallFailure::Failed("结果未知".into()))),
        )
        .unwrap()
        .0;
        assert_eq!(known.output.status, ToolStatus::Failed);
        let lost = ToolResult::recorded(
            &call(),
            Effect::Other,
            Err(mcp_error(dogo_mcp::CallFailure::Unknown(
                "disconnect".into(),
            ))),
        )
        .unwrap()
        .0;
        assert_eq!(lost.output.status, ToolStatus::Unknown);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn exit_status_wins_over_command_output() {
        for (code, status) in [(0, ToolStatus::Completed), (7, ToolStatus::Failed)] {
            let body = format!(r#"echo '{{"success":{}}}'; exit {code}"#, code != 0);
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", &body]);
            let result = crate::tools::command::run_process(command, None)
                .await
                .unwrap();
            let (tool, audit) =
                ToolResult::recorded(&call(), Effect::Command, Ok(Output::Command(result)))
                    .unwrap();
            assert_eq!(tool.output.status, status);
            assert_eq!(audit.unwrap(), tool.output.output);
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&tool.output.output).unwrap()["exit_code"],
                code
            );
        }
    }
}
