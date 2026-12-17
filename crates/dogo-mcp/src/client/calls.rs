use super::McpTool;
use rmcp::{
    model::{CallToolRequest, CallToolRequestParams, ServerResult},
    service::{PeerRequestOptions, ServiceError},
};
use serde_json::Value;
use std::time::Duration;

/// 请求发出后失去响应时，远端可能已产生副作用，调用方不得据此直接重试。
#[derive(Debug)]
pub enum CallFailure {
    NotExecuted(String),
    Failed(String),
    Unknown(String),
}

impl McpTool {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn definition(&self) -> &Value {
        &self.definition
    }

    /// 只读提示和服务允许并行是两回事。缺少提示时按可能产生副作用处理。
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn supports_parallel(&self) -> bool {
        self.server_parallel || self.read_only
    }

    pub async fn permit(&self) -> Result<tokio::sync::OwnedSemaphorePermit, String> {
        tokio::time::timeout(Duration::from_secs(30), self.gate.clone().acquire_owned())
            .await
            .map_err(|_| "MCP 服务并发额度等待超时，未发出调用")?
            .map_err(|_| "MCP 服务已断开".into())
    }

    /// 仅通过发现时的连接发送。以结构化结果为先，其次为文本。
    pub async fn call(&self, arguments: &Value) -> Result<String, CallFailure> {
        let arguments = arguments
            .as_object()
            .ok_or_else(|| CallFailure::NotExecuted("MCP 工具参数必须为 JSON 对象".into()))?;
        let request = CallToolRequest::new(
            CallToolRequestParams::new(self.original_name.clone())
                .with_arguments(arguments.clone()),
        );
        if self.peer.is_transport_closed() {
            return Err(CallFailure::NotExecuted(
                "MCP 服务已断开，工具调用未发出".into(),
            ));
        }
        let pending = self
            .peer
            .send_cancellable_request(
                request.into(),
                PeerRequestOptions::with_timeout(Duration::from_secs(30)),
            )
            .await
            .map_err(|error| CallFailure::NotExecuted(format!("MCP 工具调用未发出：{error}")))?;
        // 已提交的调用可能在远端执行。此后等待超时或断线，无法据此判断工具是否成功。
        let reply = pending
            .await_response()
            .await
            .map_err(|error| match error {
                ServiceError::McpError(_) => CallFailure::Failed(format!("MCP 调用失败：{error}")),
                _ => CallFailure::Unknown(format!(
                    "MCP 工具执行结果未知：{error}。重试前请先核实执行情况"
                )),
            })?;
        let ServerResult::CallToolResult(result) = reply else {
            return Err(CallFailure::Unknown(
                "MCP 服务未返回工具结果，重试前请先核实执行情况".into(),
            ));
        };
        let text_blocks = result
            .content
            .iter()
            .filter_map(|item| item.as_text().map(|value| value.text.as_str()))
            .collect::<Vec<_>>();
        if result.is_error == Some(true) {
            let text = text_blocks.join("\n");
            return Err(CallFailure::Failed(if text.is_empty() {
                "MCP 工具执行失败".into()
            } else {
                text
            }));
        }
        if let Some(value) = result.structured_content {
            return Ok(value.to_string());
        }
        if text_blocks.is_empty() && !result.content.is_empty() {
            return Err(CallFailure::Failed(
                "暂只处理 MCP 的文本和结构化 JSON 结果".into(),
            ));
        }
        Ok(text_blocks.join("\n"))
    }
}
