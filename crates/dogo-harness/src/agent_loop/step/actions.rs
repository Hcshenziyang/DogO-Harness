//! 只在回合内生效的控制动作。每种动作处理自己的输入和审计，交由通用循环统一配对结果。
use super::{
    Decision, MessageHistory, StepProgress, StepResult, StepState, ToolCall, ToolOutput,
    TurnContext, TurnRunner, inference::visible_record, policy::Phase,
};
use crate::steps::StepLog;
use serde::Deserialize;
use serde_json::json;

pub(super) fn block_merge(block: &ToolCall) -> StepResult {
    let reason = serde_json::from_str::<serde_json::Value>(&block.arguments)
        .ok()
        .and_then(|args| {
            args["reason"]
                .as_str()
                .map(|s| s.trim().chars().take(2000).collect::<String>())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未提供原因".into());
    Err(format!("助手要求中止合并 · {reason}").into())
}

pub(super) fn submit(call: &ToolCall) -> StepResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Submission {
        status: String,
        summary: String,
    }
    let receipt: Submission = serde_json::from_str(&call.arguments)?;
    let answer = receipt.summary.trim();
    if answer.is_empty() || !matches!(receipt.status.as_str(), "completed" | "blocked") {
        return Err("临时助手需提交有效的完成状态和说明".into());
    }
    if receipt.status == "blocked" {
        return Err(format!("临时助手报告阻塞 · {answer}").into());
    }
    // 交接只提供结果，文件仍需经过统一验收与写回流程。
    Ok(Decision::Answer(answer.to_owned()))
}

impl TurnRunner<'_> {
    pub(super) fn retry_summary(
        &self,
        context: &TurnContext<'_>,
        failures: &mut StepProgress,
        calls: &[ToolCall],
    ) -> StepResult {
        let reason = "协作汇总不再调用工具，本批操作未执行。请使用已有交接结果直接回答。";
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Control,
            "summary_blocked",
            None,
            None,
        )?;
        self.store.update_step(step, "not_executed", Some(reason))?;
        if failures.summary_retry {
            return Err(reason.into());
        }
        failures.summary_retry = true;
        Ok(Decision::Results(
            calls
                .iter()
                .map(|call| ToolOutput::new(call, json!({"error":reason}).to_string()))
                .collect(),
        ))
    }

    pub(super) fn recall_history(
        &self,
        context: &TurnContext<'_>,
        history: &MessageHistory,
        call: &ToolCall,
    ) -> StepResult {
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
            crate::store::StepKind::Tool,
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
        Ok(Decision::Results(vec![ToolOutput::new(
            call,
            result.to_string(),
        )]))
    }

    pub(super) async fn ask_coordinator(
        &self,
        context: &TurnContext<'_>,
        n: usize,
        ask: &ToolCall,
    ) -> StepResult {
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
            crate::store::StepKind::Question,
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
        Ok(Decision::Results(vec![ToolOutput::new(ask, answer)]))
    }

    pub(super) async fn execute_generated_plan(
        &self,
        context: &mut TurnContext<'_>,
        history: &MessageHistory,
        input: &str,
        failures: &mut StepProgress,
        state: &StepState,
        calls: &[ToolCall],
    ) -> StepResult {
        let snapshot = &state.snapshot;
        let policy = &state.policy;
        let plan_limit = policy.plan_limit;
        let retry = matches!(policy.phase, Phase::PlanOnly { retry: true });
        let parsed = match calls {
            [call] if call.name == "plan_tasks" => crate::agent_loop::team::generated_plan(
                &call.arguments,
                input,
                &snapshot.delegate_targets,
            )
            .map(|plan| (call, plan)),
            _ => Err("请将所有协作分工放在同一次规划中".to_owned()),
        };
        let (call, plan) = match parsed {
            Ok(value) => value,
            Err(reason) if !retry && plan_limit >= 2 => {
                let step = self.store.begin_step(
                    self.run_id,
                    context.agent_id,
                    crate::store::StepKind::Control,
                    "replan",
                    None,
                    Some(&reason),
                )?;
                self.store.update_step(
                    step,
                    "completed",
                    Some("本批未执行，仅重试一次协作规划"),
                )?;
                failures.plan_retry = Some(reason);
                return Ok(Decision::Retry);
            }
            Err(reason) => return Err(reason.into()),
        };
        if plan.len() > plan_limit {
            return Err("自动拆分超出本轮步数预算".into());
        }
        if !self.store.nodes(self.run_id)?.is_empty() {
            return Err("本轮已创建协作流程".into());
        }
        let dialogue = if context.preferences.share_dialogue {
            crate::conversation::visible_excerpt(history, context.preferences.history_turns)
        } else {
            String::new()
        };
        let (_, handoff) = self
            .execute_plan(context, snapshot, &plan, input, &dialogue, &[])
            .await?;
        context.staged = true;
        Ok(Decision::Results(vec![ToolOutput::new(call, handoff)]))
    }
}
