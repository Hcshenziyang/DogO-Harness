//! 推理前依次检查回合预算、并发名额和工具快照，再按模型上下文裁剪消息。
//! 请求对象拥有并发名额，dogo-agent 完成推理后立即释放。
use super::{
    MessageHistory, StepProgress, StepResult, StepState, TurnContext, TurnRunner,
    policy::{Budget, Phase},
    prompt::Prompt,
};
use crate::agent::Policy;
use crate::llm::ModelRequest;
use crate::steps::StepLog;
use dogo_agent::Prepared;
use dogo_ai::{ModelInput, TextSink, assistant_text};
use serde_json::{Value, json};
use std::{borrow::Cow, sync::atomic::Ordering};

impl<'r> TurnRunner<'r> {
    fn reserve_step(&self, context: &TurnContext<'_>, number: usize) -> StepResult<Budget> {
        if self.store.paused(self.run_id)? {
            return Err("任务已在步骤边界暂停".into());
        }
        self.check_budget(context)?;
        let cap = context.preferences.step_limit;
        if cap > 0 && number > cap.saturating_add(self.bonus) {
            return Err("达到助手设置的模型步数上限".into());
        }
        let limit = context
            .tools
            .temporary
            .as_ref()
            .map_or(0, |role| role.step_limit);
        if limit > 0 && number > limit {
            return Err("临时角色已达到本步骤的模型调用上限".into());
        }
        // 并行子任务共享总额度，同时必须为父会话保留最后一次汇总。
        self.remaining_steps
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |remaining| {
                if context.conversation_id.is_none() && remaining <= 1 {
                    None
                } else {
                    remaining.checked_sub(1)
                }
            })
            .map_err(|_| "达到本次任务的模型步数上限")?;
        Ok(Budget { number, limit })
    }

    pub(super) async fn prepare_inference<'a>(
        &self,
        context: &'a TurnContext<'_>,
        history: &MessageHistory,
        input: &str,
        failures: &mut StepProgress,
        number: usize,
    ) -> StepResult<Prepared<'a, ModelRequest<'r>, StepState>>
    where
        'r: 'a,
    {
        let budget = self.reserve_step(context, number)?;
        // 模型请求记录可用工具，执行时仍需复核授权。
        let permit = self
            .resources
            .permit(context.agent_id, context.preferences.max_parallel)
            .await?;
        let mut request = self.client.request(permit).await?;
        if context.tools.temporary.is_some() {
            request.pin_model();
        }
        context.tools.check_temporary()?;

        let (prompt, snapshot, policy) =
            self.prepare_step(context, input, failures, budget).await?;
        let Prompt {
            mut instructions,
            definitions,
        } = prompt;
        let original = messages_for_step(
            context,
            history,
            input,
            matches!(policy.phase, Phase::Summary),
        );
        let messages = crate::conversation::window(
            &original,
            context.preferences,
            &instructions,
            &definitions,
            context.model,
            !context.review_files.is_empty(),
        )?;
        let omitted = original.len().saturating_sub(messages.len());
        if policy.recall && omitted > 0 {
            add_excerpts(
                &original[..omitted],
                &mut instructions,
                &messages,
                &definitions,
                context.preferences.context_kib,
            )?;
        }
        let effort = context.preferences.effort_for(context.model);
        let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
        let detail = json!({
            "input_bytes": size,
            "omitted": omitted,
            "quick": context.preferences.quick,
            "effort": effort
        })
        .to_string();
        let model_step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Model,
            context.model,
            None,
            Some(&detail),
        )?;
        Ok(Prepared {
            model: request,
            input: ModelInput {
                model: context.model,
                instructions: instructions.into(),
                input: messages.into(),
                effort,
                tools: definitions.into(),
                // 子任务的流式正文不能混入父会话。
                partial: context
                    .conversation_id
                    .map(|_| self.partial as &dyn TextSink),
            },
            state: StepState {
                policy,
                snapshot,
                model_step,
                size,
            },
        })
    }
}

fn messages_for_step<'a>(
    context: &TurnContext<'_>,
    history: &'a MessageHistory,
    input: &str,
    summary: bool,
) -> Cow<'a, [Value]> {
    let mut original = Cow::Borrowed(history.messages());
    if !context.handoff.is_empty()
        && let Some(message) = original
            .to_mut()
            .iter_mut()
            .rev()
            .find(|m| m["role"] == "user" && m.get("dogo_steer").is_none())
    {
        // 汇总阶段把用户约束放在末尾，审查阶段保留结构化裁决要求。
        let handoff = &context.handoff;
        message["content"] = if summary {
                    format!("协作记录（仅供核实）\n{handoff}\n\n请按用户原始要求作答\n{input}")
                } else {
                    format!("{input}\n\n以下为候选版本的工作记录，仅供核实。\n{handoff}\n\n请审查候选文件。最终答复必须通过 review_changes 的 summary 提交。")
                }
                .into();
    }

    original
}

fn add_excerpts(
    earlier: &[Value],
    instructions: &mut String,
    messages: &[Value],
    definitions: &[Value],
    context_kib: usize,
) -> StepResult<()> {
    let omitted = earlier.len();
    let mut lines = vec![];
    for (index, item) in earlier.iter().enumerate().rev() {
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
    let budget = context_kib * 1024;
    let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
    let room = if budget == 0 {
        4096
    } else {
        budget.saturating_sub(size + 64).min(4096)
    };
    if room >= 150 {
        instructions.push_str(&summary[..summary.floor_char_boundary(room.min(summary.len()))]);
    }

    Ok(())
}

pub(super) fn visible_record(item: &serde_json::Value) -> Option<(&'static str, String)> {
    if item["role"] == "user" {
        return Some(("用户", item["content"].as_str()?.into()));
    }
    if item["type"] == "function_call_output" {
        return Some(("工具", item["output"].as_str()?.into()));
    }
    assistant_text(item).map(|s| ("助手", s))
}
