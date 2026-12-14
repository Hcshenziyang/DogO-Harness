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
        input: &str,
        failures: &mut RepeatedFailure,
    ) -> Result<StepOutcome, Box<dyn Error>> {
        // 模型请求记录可用工具，执行时仍需复核授权。
        let request = self.client.request().await?;
        let snapshot = context
            .tools
            .snapshot(context.conversation_id.is_some() && self.workflow.is_none())
            .await?;
        let instructions =
            snapshot.skill_instructions(&context.instructions, input, context.preferences);
        let mut definitions = snapshot.definitions();
        if context.staged {
            definitions.as_array_mut().unwrap().push(json!({
                "type":"function","name":"block_merge",
                "description":"明确阻止本轮协作写回项目，并报告阻塞原因。仅在任务无法完成或有阻塞性问题时调用。",
                "parameters":{"type":"object","properties":{"reason":{"type":"string"}},"required":["reason"],"additionalProperties":false}
            }));
        }
        let mut original = std::borrow::Cow::Borrowed(history.messages());
        if !context.handoff.is_empty() {
            if let Some(message) = original
                .to_mut()
                .iter_mut()
                .rev()
                .find(|m| m["role"] == "user")
            {
                message["content"] = json!(format!(
                    "{input}\n\n以下是同一任务中其他助手的工作记录，请核实这些结论并汇总交付。\n{}",
                    context.handoff
                ));
            }
        }
        let messages = crate::conversation::window(
            &original,
            context.preferences,
            &instructions,
            &definitions,
            context.model,
        )?;
        let effort = context.preferences.effort_for(context.model);
        let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
        let detail=json!({"input_bytes":size,"omitted":original.len()-messages.len(),"quick":context.preferences.quick,"effort":effort}).to_string();
        let model_step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            "model",
            context.model,
            None,
            Some(&detail),
        )?;
        let (output, calls) = {
            let output = request
                .ask_llm(
                    context.model,
                    &instructions,
                    &messages,
                    effort,
                    &definitions,
                    // 子任务的流式正文不能混入父会话。
                    context.conversation_id.map(|_| self.partial),
                )
                .await;
            let output = output.and_then(|output| {
                let calls = validate_output(&output)?;
                Ok((output, calls))
            });
            self.store.update_step(
                model_step,
                if output.is_ok() {
                    "completed"
                } else {
                    "failed"
                },
                None,
            )?;
            output?
        };
        if context.staged
            && let Some(block) = calls.iter().find(|c| c.name == "block_merge")
        {
            let reason = serde_json::from_str::<serde_json::Value>(&block.arguments)
                .ok()
                .and_then(|args| {
                    args["reason"]
                        .as_str()
                        .map(|s| s.trim().chars().take(2000).collect::<String>())
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "未提供原因".into());
            return Err(format!("助手要求中止合并 · {reason}").into());
        }
        if calls.is_empty() {
            let answer = output
                .iter()
                .rev()
                .find_map(assistant_text)
                .ok_or("模型没有返回正文或工具调用")?;
            history.add_output(output);
            return Ok(StepOutcome::Finished(answer));
        }

        self.partial.lock().unwrap().clear();
        let mut requests = Vec::with_capacity(calls.len());
        for call in &calls {
            requests.push(tools::ToolRequest {
                call_id: &call.call_id,
                name: &call.name,
                arguments: &call.arguments,
            });
        }
        history.add_output(output);

        // 连续委派共用一个并行组，其他工具仍按原顺序和权限分批。
        for group in requests
            .chunk_by(|a, b| (a.name == tools::DELEGATE_TASK) == (b.name == tools::DELEGATE_TASK))
        {
            if group.len() > 1 && group[0].name == tools::DELEGATE_TASK {
                let replies = self.parallel_delegates(context, &snapshot, group).await?;
                for (request, result) in group.iter().zip(replies) {
                    history.add_tool_result(request.call_id, result);
                }
            } else if let [request] = group
                && request.name == tools::DELEGATE_TASK
            {
                let detail = request.detail(None);
                let step = self.store.begin_step(
                    self.run_id,
                    context.agent_id,
                    "tool",
                    request.name,
                    Some(request.call_id),
                    detail.as_deref(),
                )?;
                let result = self
                    .delegate(context, &snapshot, request)
                    .await
                    .unwrap_or_else(|error| json!({ "error": error }).to_string());
                self.store.update_step(step, tool_status(&result), None)?;
                failures.observe(request, &result)?;
                history.add_tool_result(request.call_id, result);
            } else {
                let results = context
                    .tools
                    .call_batch(self.run_id, group, &snapshot)
                    .await?;
                for (call, result) in group.iter().zip(results) {
                    failures.observe(call, &result)?;
                    history.add_tool_result(call.call_id, result);
                }
            }
        }
        Ok(StepOutcome::Continue)
    }
}

fn tool_status(result: &str) -> &'static str {
    match serde_json::from_str::<serde_json::Value>(result) {
        Ok(value) if value.get("error").is_some() || value["success"] == false => "failed",
        _ => "completed",
    }
}

fn validate_output(output: &[serde_json::Value]) -> Result<Vec<ToolCall>, Box<dyn Error>> {
    let calls = output
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(ToolCall::deserialize)
        .collect::<Result<Vec<_>, _>>()?;
    let mut ids = HashSet::new();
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
    }
    if calls.is_empty() && !output.iter().any(|item| assistant_text(item).is_some()) {
        return Err("模型没有返回正文或工具调用".into());
    }
    Ok(calls)
}

#[derive(Default)]
pub(super) struct RepeatedFailure {
    previous: Option<serde_json::Value>,
    count: u8,
}
impl RepeatedFailure {
    fn observe(
        &mut self,
        call: &tools::ToolRequest<'_>,
        result: &str,
    ) -> Result<(), Box<dyn Error>> {
        let failure = serde_json::from_str::<serde_json::Value>(result)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned));
        let Some(error) = failure else {
            *self = Self::default();
            return Ok(());
        };
        let args = serde_json::from_str::<serde_json::Value>(call.arguments)
            .unwrap_or_else(|_| json!(call.arguments));
        let key = json!([call.name, args, error]);
        if self.previous.as_ref() == Some(&key) {
            self.count += 1
        } else {
            self.previous = Some(key);
            self.count = 1
        }
        if self.count >= 3 {
            return Err(format!(
                "工具 {} 以相同参数连续失败 3 次，已停止。请检查执行记录后调整任务或授权。",
                call.name
            )
            .into());
        }
        Ok(())
    }
}
