//! 一个 Step 对应一次模型请求，并处理该次响应中的全部工具调用。
use super::{TurnContext, TurnRunner};
use crate::{
    conversation::{MessageHistory, assistant_text},
    tools,
};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashSet, error::Error};

// ******************************** 工具调用请求 ********************************

/// 模型返回的一条工具调用。`arguments` 是 JSON 字符串，`call_id` 用来匹配执行结果。
#[derive(Deserialize)]
struct ToolCall {
    call_id: String,
    name: String,
    arguments: String,
    status: Option<String>,
}

pub(super) enum StepOutcome {
    Continue,
    Finished(String),
}

impl TurnRunner<'_> {
    pub(super) async fn run_step(
        &self,
        context: &TurnContext<'_>,
        history: &mut MessageHistory,
    ) -> Result<StepOutcome, Box<dyn Error>> {
        // 一次模型响应和它提出的整批调用使用同一份授权；ask_llm 返回时已释放模型名额。
        let request = self.client.request().await?;
        let snapshot = context
            .tools
            .snapshot(context.conversation_id.is_some())
            .await?;
        let output = request
            .ask_llm(
                context.model,
                &context.instructions,
                history.messages(),
                &snapshot.definitions(),
            )
            .await?;
        let calls = output
            .iter()
            .filter(|item| item["type"] == "function_call")
            .map(ToolCall::deserialize)
            .collect::<Result<Vec<_>, _>>()?;
        if calls.is_empty() {
            let answer = output
                .iter()
                .rev()
                .find_map(assistant_text)
                .ok_or("模型没有返回正文或工具调用")?;
            history.add_output(output);
            return Ok(StepOutcome::Finished(answer));
        }

        let mut ids = HashSet::new();
        let mut requests = Vec::with_capacity(calls.len());
        for call in &calls {
            if call.call_id.trim().is_empty()
                || call.name.trim().is_empty()
                || !ids.insert(&call.call_id)
                || call
                    .status
                    .as_deref()
                    .is_some_and(|status| status != "completed")
            {
                return Err("模型返回了无效的工具调用".into());
            }
            requests.push(tools::ToolRequest {
                call_id: &call.call_id,
                name: &call.name,
                arguments: &call.arguments,
            });
        }
        history.add_output(output);

        // 委派独占这个批次的位置，前后的普通工具仍按既有并行规则处理。
        for group in requests
            .chunk_by(|a, b| a.name != tools::DELEGATE_TASK && b.name != tools::DELEGATE_TASK)
        {
            if let [request] = group
                && request.name == tools::DELEGATE_TASK
            {
                let result = self
                    .delegate(context, &snapshot, request)
                    .await
                    .unwrap_or_else(|error| json!({ "error": error }).to_string());
                history.add_tool_result(request.call_id, result);
            } else {
                let results = context.tools.call_batch(group, &snapshot).await;
                for (call, result) in group.iter().zip(results) {
                    history.add_tool_result(call.call_id, result);
                }
            }
        }
        Ok(StepOutcome::Continue)
    }
}
