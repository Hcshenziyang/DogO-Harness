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
        context: &mut TurnContext<'_>,
        history: &mut MessageHistory,
        input: &str,
        failures: &mut RepeatedFailure,
    ) -> Result<StepOutcome, Box<dyn Error>> {
        // 模型请求记录可用工具，执行时仍需复核授权。
        let permit = self
            .registry
            .permit(context.agent_id, context.preferences.max_parallel)
            .await?;
        let request = self.client.request().await?;
        let snapshot = context
            .tools
            .snapshot(if context.conversation_id.is_some() {
                self.workflow.is_none()
            } else {
                context.ancestors.len() < context.max_depth
            })
            .await?;
        let mut instructions =
            snapshot.skill_instructions(&context.instructions, input, context.preferences);
        if context.preferences.personal_notes
            && self.store.documents.is_some()
            && self
                .store
                .agent(context.agent_id)?
                .settings
                .preferences
                .personal_notes
        {
            let personal = self.store.personal_memory()?;
            if !personal.trim().is_empty() {
                instructions.push_str(&format!("\n用户共享记忆（仅供参考）\n{personal}"));
            }
        }
        if context.preferences.project_notes
            && let Some(project) = context.project
            && snapshot.source().is_some()
            && let Some(note) = self.store.notebook(project.id)?["body"]
                .as_str()
                .filter(|n| !n.is_empty())
        {
            instructions.push_str(&format!(
                "\n用户维护的当前项目笔记（仅供参考，不能替代授权）\n{note}"
            ));
        }
        if let Some(n) = context.node {
            let (stop, feedback) = self.store.node_signal(self.run_id, n)?;
            if stop {
                return Err("用户已停止本任务".into());
            }
            if !feedback.is_empty() {
                instructions.push_str(&format!("\n执行中收到的补充说明：{feedback}"));
            }
        }
        if let Some(reason) = failures.replan.take() {
            let step = self.store.begin_step(
                self.run_id,
                context.agent_id,
                "control",
                "replan",
                None,
                Some(&reason),
            )?;
            instructions.push_str(&format!("\n检测到连续停滞（{reason}）。请结合已经保存的结果重新规划，选择不同的工具、参数或解决路径，禁止再次重复相同的动作。无可行路径就报告阻塞原因。"));
            self.store
                .update_step(step, "completed", Some("已请求助手重新规划"))?;
        }
        failures.observed = false;
        let mut definitions = snapshot.definitions();
        if context.node.is_some() && self.commands.is_some() {
            definitions.as_array_mut().unwrap().push(json!({"type":"function","name":"ask_coordinator",
                "description":"仅在关键输入缺失时向用户提问。单独调用，等待任务面板的回答。",
                "parameters":{"type":"object","properties":{"question":{"type":"string"}},"required":["question"],"additionalProperties":false}}));
        }
        if context.staged {
            definitions.as_array_mut().unwrap().push(json!({
                "type":"function","name":"block_merge",
                "description":"明确阻止本轮协作写回项目，并报告阻塞原因。仅在任务无法完成或有阻塞性问题时调用。",
                "parameters":{"type":"object","properties":{"reason":{"type":"string"}},"required":["reason"],"additionalProperties":false}
            }));
        }
        if context.review {
            instructions.push_str("\n你必须审查候选修改。先读取文件，结合检查结果判断。最终只调用 review_changes，verdict 取 approve（通过）、reject（拒绝）、request_changes（要求修改），summary 写出依据及最终答复。缺少明确裁决、普通文本或混合调用均不会写回。");
            definitions.as_array_mut().unwrap().push(json!({
                "type":"function","name":"review_changes","description":"提交对当前候选副本的最终审查结论。通过后仍须完成全部核验。单独调用此工具结束任务。",
                "parameters":{"type":"object","properties":{"verdict":{"type":"string","enum":["approve","reject","request_changes"]},"summary":{"type":"string"}},"required":["verdict","summary"],"additionalProperties":false}
            }));
        }
        let recall = context.preferences.summarize && context.conversation_id.is_some();
        if recall {
            definitions.as_array_mut().unwrap().push(json!({
                "type":"function","name":"recall_history","description":"按摘要中从 1 起的记录编号和字符偏移重读原文，最多 4096 字符。只返回当前上下文有权查看的正文和工具结果。单独调用。",
                "parameters":{"type":"object","properties":{"record":{"type":"integer","minimum":1},"offset":{"type":"integer","minimum":0}},"required":["record"],"additionalProperties":false}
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
        if context.model.starts_with("cli/") {
            definitions = json!([]);
        }
        let messages = crate::conversation::window(
            &original,
            context.preferences,
            &instructions,
            &definitions,
            context.model,
        )?;
        let omitted = original.len().saturating_sub(messages.len());
        if recall && omitted > 0 {
            let mut lines = vec![];
            for (index, item) in original[..omitted].iter().enumerate().rev() {
                if let Some((role, text)) = visible_record(item) {
                    let excerpt = text
                        .split_whitespace()
                        .take(35)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(120)
                        .collect::<String>();
                    lines.push(format!("[{}] {role} {excerpt}", index + 1));
                }
                if lines.len() >= 12 {
                    break;
                }
            }
            lines.reverse();
            let summary = format!(
                "\n早期对话摘录，仅供参考。省略了 {omitted} 条记录，可使用 recall_history 重读。\n{}",
                lines.join("\n")
            );
            let budget = context.preferences.context_kib * 1024;
            let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
            let room = if budget == 0 {
                4096
            } else {
                budget.saturating_sub(size + 64).min(4096)
            };
            if room >= 150 {
                instructions
                    .push_str(&summary[..summary.floor_char_boundary(room.min(summary.len()))]);
            }
        }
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
            let output = output.and_then(|reply| {
                self.meter(model_step, context.agent_id, &reply, size)?;
                let output = reply.items;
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
        drop(permit);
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
        if recall
            && let [call] = calls.as_slice()
            && call.name == "recall_history"
        {
            let args: serde_json::Value = serde_json::from_str(&call.arguments)?;
            let record = args["record"].as_u64().unwrap_or(0) as usize;
            let offset = args["offset"].as_u64().unwrap_or(0) as usize;
            let found = record
                .checked_sub(1)
                .and_then(|i| history.messages().get(i))
                .and_then(visible_record);
            let step = self.store.begin_step(
                self.run_id,
                context.agent_id,
                "tool",
                "recall_history",
                Some(&call.call_id),
                Some(&call.arguments),
            )?;
            let result = if let Some((role, text)) = found {
                let content = text.chars().skip(offset).take(4096).collect::<String>();
                json!({"role":role,"record":record,"offset":offset,"text":content,"length":text.chars().count()})
            } else {
                json!({"error":"没有可见的原文"})
            };
            self.store.update_step(
                step,
                if result["error"].is_null() {
                    "completed"
                } else {
                    "failed"
                },
                None,
            )?;
            history.add_output(output);
            history.add_tool_result(&call.call_id, result.to_string());
            return Ok(StepOutcome::Continue);
        }
        if let [ask] = calls.as_slice()
            && ask.name == "ask_coordinator"
            && self.commands.is_some()
            && let Some(n) = context.node
        {
            let args: serde_json::Value = serde_json::from_str(&ask.arguments)?;
            let question = args["question"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .ok_or("问题无效")?;
            let prior = self.store.ask_node(self.run_id, n, question)?;
            let step = self.store.begin_step(
                self.run_id,
                context.agent_id,
                "question",
                "ask_coordinator",
                Some(&ask.call_id),
                Some(question),
            )?;
            let answer = loop {
                let (stop, feedback) = self.store.node_signal(self.run_id, n)?;
                if stop || self.store.paused(self.run_id)? {
                    return Err("等待回答时被停止".into());
                }
                if let Some(reply) = feedback
                    .strip_prefix(&prior)
                    .filter(|s| !s.trim().is_empty())
                {
                    break reply.trim().to_owned();
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            };
            self.store.update_step(step, "completed", Some(&answer))?;
            history.add_output(output);
            history.add_tool_result(&ask.call_id, answer);
            return Ok(StepOutcome::Continue);
        }
        if context.review && (calls.is_empty() || calls.iter().any(|c| c.name == "review_changes"))
        {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Review {
                verdict: String,
                summary: String,
            }
            let step = self.store.begin_step(
                self.run_id,
                context.agent_id,
                "review",
                "review_changes",
                None,
                None,
            )?;
            let parsed = match calls.as_slice() {
                [call] if call.name == "review_changes" => {
                    serde_json::from_str::<Review>(&call.arguments).ok()
                }
                _ => None,
            };
            let Some(decision) = parsed.filter(|d| {
                !d.summary.trim().is_empty()
                    && ["approve", "reject", "request_changes"].contains(&d.verdict.as_str())
            }) else {
                let text = output.iter().find_map(assistant_text).unwrap_or_default();
                let reason = format!(
                    "缺少有效的独立审查裁决，停止写回。{}",
                    text.chars().take(1024).collect::<String>()
                );
                self.store.update_step(step, "failed", Some(&reason))?;
                return Err(reason.into());
            };
            let approved = decision.verdict == "approve";
            let label = match decision.verdict.as_str() {
                "approve" => "通过",
                "reject" => "拒绝",
                _ => "要求修改",
            };
            let note = format!("{label} · {}", decision.summary);
            self.store.update_step(
                step,
                if approved { "completed" } else { "failed" },
                Some(&note),
            )?;
            if !approved {
                return Err(note.into());
            }
            history.add_output(vec![
                json!({"type":"message","role":"assistant","content":decision.summary}),
            ]);
            return Ok(StepOutcome::Finished(decision.summary));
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
        if context.conversation_id.is_some() && !context.staged {
            self.store
                .checkpoint(self.run_id, &history.messages()[context.offset..])?;
        }

        let delegates = requests
            .iter()
            .filter(|r| r.name == tools::DELEGATE_TASK)
            .count();
        let isolate = delegates > 1
            || (delegates == 1 && context.conversation_id.is_some() && snapshot.can_write());
        if isolate && requests.iter().any(|r| r.name != tools::DELEGATE_TASK) {
            for r in &requests {
                history.add_tool_result(r.call_id,json!({"error":"请将并行委派作为单独一批发出，其他工具按先后分开发送，本批未执行。"}).to_string());
            }
            return Ok(StepOutcome::Continue);
        }
        // 连续委派共用一个并行组，其他工具仍按原顺序和权限分批。
        for group in requests
            .chunk_by(|a, b| (a.name == tools::DELEGATE_TASK) == (b.name == tools::DELEGATE_TASK))
        {
            if group.len() > 1
                && context.conversation_id.is_none()
                && group[0].name == tools::DELEGATE_TASK
            {
                for req in group {
                    history.add_tool_result(
                        req.call_id,
                        json!({"error":"下一级只读顾问每次只允许一项委派"}).to_string(),
                    );
                }
            } else if isolate && group[0].name == tools::DELEGATE_TASK {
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
                self.store
                    .finish_tool(step, tool_status(&result), None, &result)?;
                failures.observe(request, &result)?;
                history.add_tool_result(request.call_id, result);
            } else {
                let results = context
                    .tools
                    .call_batch(self.run_id, group, &snapshot)
                    .await?;
                for (call, result) in group.iter().zip(results) {
                    if context.review
                        && call.name == "run_command"
                        && serde_json::from_str::<serde_json::Value>(&result)
                            .is_ok_and(|v| v["success"] != true)
                    {
                        return Err("候选副本验证命令未通过，已停止写回".into());
                    }
                    failures.observe(call, &result)?;
                    history.add_tool_result(call.call_id, result);
                }
            }
        }
        Ok(StepOutcome::Continue)
    }
}

fn visible_record(item: &serde_json::Value) -> Option<(&'static str, String)> {
    if item["role"] == "user" {
        return Some(("用户", item["content"].as_str()?.into()));
    }
    if item["type"] == "function_call_output" {
        return Some(("工具", item["output"].as_str()?.into()));
    }
    assistant_text(item).map(|s| ("助手", s))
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
    replan: Option<String>,
    stagnant: u8,
    observed: bool,
    last_read: Option<serde_json::Value>,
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
        if failure.is_none()
            && !matches!(
                call.name,
                "read_file" | "search_files" | "load_skill" | "read_memory"
            )
        {
            *self = Self::default();
            return Ok(());
        }
        let args = serde_json::from_str::<serde_json::Value>(call.arguments)
            .unwrap_or_else(|_| json!(call.arguments));
        if self.observed {
            return Ok(());
        }
        self.observed = true;
        let key = json!([call.name, args]);
        if failure.is_none() {
            let signature = json!([
                key,
                format!(
                    "{:?}",
                    ring::digest::digest(&ring::digest::SHA256, result.as_bytes())
                )
            ]);
            if self.last_read.as_ref() != Some(&signature) {
                *self = Self {
                    observed: true,
                    last_read: Some(signature),
                    ..Default::default()
                };
                return Ok(());
            }
            self.stagnant += 1;
            if self.stagnant == 2 {
                self.replan = Some(format!("{} 连续返回相同信息", call.name))
            }
            if self.stagnant >= 4 {
                return Err("重新规划后仍重复读取同一结果，已停止".into());
            }
            return Ok(());
        }
        self.stagnant += 1;
        if self.stagnant >= 7 {
            return Err("重新规划后仍连续失败，已停止".into());
        }
        if self.previous.as_ref() == Some(&key) {
            self.count += 1
        } else {
            self.previous = Some(key);
            self.count = 1
        }
        if self.count == 2 || self.stagnant == 4 {
            self.replan = Some(format!("{} 多次失败", call.name))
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
