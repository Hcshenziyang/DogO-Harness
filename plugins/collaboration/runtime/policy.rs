//! 编排步骤的工具控制规则，必须在整批操作开始之前完成分类。
use super::StepResult;
use dogo_agent::ToolCall;
use dogo_harness::tools::DELEGATE_TASK;

#[cfg(feature = "delivery")]
pub(crate) enum Review {
    Reading(Vec<String>),
    Inspecting,
    VerdictOnly,
}

pub(crate) enum Phase {
    Work,
    ContextOnly,
    Summary,
    Replan,
    #[cfg(feature = "delivery")]
    Review(Review),
}

/// 生存期限定在一次助手回合内。仅重试记录跨步骤保留，工具资格和阶段每步重新计算。
pub(crate) struct StepPolicy {
    delivery: bool,
    pub(super) plan_retry: Option<String>,
    summary_retry: bool,
    pub(crate) phase: Phase,
    pub(crate) can_plan: bool,
    pub(crate) ask_node: Option<usize>,
    pub(crate) can_submit: bool,
    pub(crate) recall: bool,
}

pub(crate) enum Action<'a> {
    Answer,
    RejectSummary,
    Plan,
    #[cfg(feature = "delivery")]
    Review(&'a Review),
    Submit(&'a ToolCall),
    Block(&'a ToolCall),
    Ask(usize, &'a ToolCall),
    Recall(&'a ToolCall),
    Tools,
}

impl Action<'_> {
    pub(super) fn uses_commentary(&self) -> bool {
        matches!(self, Self::Tools | Self::Plan)
    }
}

impl StepPolicy {
    pub(super) fn new(delivery: bool) -> Self {
        Self {
            phase: Phase::Work,
            delivery,
            plan_retry: None,
            summary_retry: false,
            can_plan: false,
            ask_node: None,
            can_submit: false,
            recall: false,
        }
    }

    pub(crate) fn classify<'a>(&'a self, calls: &'a [ToolCall]) -> StepResult<Action<'a>> {
        let single = match calls {
            [call] => Some(call),
            _ => None,
        };
        let has = |name: &str| calls.iter().any(|c| c.name == name);
        let only = |name: &str| single.is_some_and(|c| c.name == name);
        match &self.phase {
            Phase::ContextOnly if !calls.is_empty() => {
                return Err("仅使用会话材料的步骤禁止工具调用，本批操作未执行".into());
            }
            Phase::Summary if !calls.is_empty() => return Ok(Action::RejectSummary),
            Phase::Replan => {
                if !only("plan_tasks") {
                    return Err("重新规划仍未收到单独的 plan_tasks，本批操作未执行".into());
                }
                return Ok(Action::Plan);
            }
            #[cfg(feature = "delivery")]
            Phase::Review(review) => {
                if matches!(review, Review::VerdictOnly)
                    && !calls.is_empty()
                    && !only("review_changes")
                {
                    return Err("已读完候选改动，当前仅可单独提交裁决，本批操作未执行".into());
                }
                // 裁决缺失、过早或和其他调用混发时，审查处理器会记录失败，整批不执行。
                if calls.is_empty() || has("review_changes") {
                    return Ok(Action::Review(review));
                }
            }
            _ => {}
        }
        if calls.is_empty() {
            return Ok(Action::Answer);
        }
        if let Some(block) = calls.iter().find(|c| c.name == "block_merge") {
            return Ok(Action::Block(block));
        }
        if has("submit_result") {
            let call = single.ok_or("请在其他工具执行完成后单独交接，本批操作未执行")?;
            if !self.can_submit {
                return Err("当前步骤不可使用临时助手交接，审查必须提交明确裁决".into());
            }
            return Ok(Action::Submit(call));
        }
        if self.can_plan && (has("plan_tasks") || has(DELEGATE_TASK)) {
            return Ok(Action::Plan);
        }
        if let Some(call) = single {
            match (call.name.as_str(), self.ask_node) {
                ("ask_coordinator", Some(node)) => return Ok(Action::Ask(node, call)),
                ("recall_history", _) if self.recall => return Ok(Action::Recall(call)),
                _ => {}
            }
        }
        if calls.iter().any(|c| {
            matches!(
                c.name.as_str(),
                "review_changes" | "plan_tasks" | "ask_coordinator" | "recall_history"
            )
        }) {
            return Err("控制调用必须在当前阶段获得授权并单独提交，本批操作未执行".into());
        }
        Ok(Action::Tools)
    }
}

use super::{Flow, prompt};
use dogo_agent::{Decision, EventSink, ToolOutput};
use dogo_harness::{
    runtime::turn::{Reply, StepControls, StepProgress, StepPrompt, TurnContext, TurnRunner},
    tools::ToolSnapshot,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::borrow::Cow;

impl StepControls for StepPolicy {
    fn prepare(
        &mut self,
        runner: &TurnRunner<'_>,
        context: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        prompt: &mut StepPrompt,
    ) -> StepResult<()> {
        self.phase = if context.context_only {
            Phase::ContextOnly
        } else if context.staged
            && context.conversation_id.is_some()
            && context.review_files.is_none()
        {
            prompt::append_summary(&mut prompt.instructions);
            Phase::Summary
        } else {
            Phase::Work
        };
        if !snapshot.targets().is_empty() && !snapshot.allows_temporary() {
            prompt.instructions.push_str(if context.conversation_id.is_none() {
                "\n下一层只允许单次只读咨询。"
            } else if !self.delivery {
                "\n固定助手仅做只读咨询，每批最多调用一次 delegate_task。"
            } else {
                "\n同批多个委派使用独立副本并行执行并合并，存在依赖时请等前序结果再委派。可写委派和并行委派都需单独成批。"
            });
        }
        Flow {
            runner,
            delivery: self.delivery,
        }
        .configure_controls(
            context,
            snapshot,
            self,
            &mut prompt.instructions,
            &mut prompt.definitions,
        )?;
        #[cfg(feature = "delivery")]
        if let Some(files) = &context.review_files {
            if !self.delivery {
                return Err("功能 delivery 已关闭，请启用后重启服务".into());
            }
            let review = Review::prepare(context, snapshot, files)?;
            review.configure(&mut prompt.instructions, &mut prompt.definitions);
            self.phase = Phase::Review(review);
        }
        prompt.commentary &= matches!(self.phase, Phase::Work);
        prompt.recall &= match &self.phase {
            Phase::Work => true,
            #[cfg(feature = "delivery")]
            Phase::Review(review) => !matches!(review, Review::VerdictOnly),
            _ => false,
        };
        self.recall = prompt.recall;
        Ok(())
    }

    fn messages<'a>(
        &self,
        context: &TurnContext<'_>,
        original: Cow<'a, [Value]>,
        input: &str,
    ) -> Cow<'a, [Value]> {
        prompt::with_handoff(
            context,
            original,
            input,
            matches!(self.phase, Phase::Summary),
        )
    }

    fn decide<'a>(
        &'a mut self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        reply: Reply<'a>,
    ) -> BoxFuture<'a, StepResult> {
        Box::pin(async move {
            let runner = Flow {
                runner,
                delivery: self.delivery,
            };
            let calls = reply.calls;
            let action = self.classify(calls)?;
            if action.uses_commentary() {
                runner.record_commentary(context, reply.output);
            }
            match action {
                Action::Answer | Action::Tools => Ok(Decision::Proceed),
                Action::RejectSummary => {
                    runner.retry_summary(context, &mut self.summary_retry, calls)
                }
                #[cfg(feature = "delivery")]
                Action::Review(review) => {
                    runner.review_result(context, review, reply.output, calls)
                }
                Action::Submit(call) => runner.submit_handoff(call),
                Action::Block(call) => runner.block_merge(call),
                Action::Recall(call) => runner.recall_history(context, reply.history, call),
                Action::Ask(node, call) => runner.ask_coordinator(context, node, call).await,
                Action::Plan => {
                    runner
                        .execute_generated_plan(
                            context,
                            &mut self.plan_retry,
                            reply,
                            matches!(self.phase, Phase::Replan),
                        )
                        .await
                }
            }
        })
    }

    fn delegate_group<'a>(
        &self,
        runner: &'a TurnRunner<'_>,
        context: &'a mut TurnContext<'_>,
        progress: &'a mut StepProgress,
        snapshot: &'a ToolSnapshot,
        calls: &'a [ToolCall],
        events: &'a dyn EventSink,
    ) -> Option<BoxFuture<'a, StepResult<Vec<ToolOutput>>>> {
        let count = calls.iter().filter(|c| c.name == DELEGATE_TASK).count();
        if !self.delivery
            || context.conversation_id.is_none()
            || (count == 1 && !snapshot.can_write())
        {
            return None;
        }
        let flow = Flow {
            runner,
            delivery: self.delivery,
        };
        Some(Box::pin(async move {
            flow.execute_delegations(context, progress, snapshot, calls, events)
                .await
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(phase: Phase) -> StepPolicy {
        StepPolicy {
            phase,
            ask_node: Some(3),
            recall: true,
            ..StepPolicy::new(true)
        }
    }

    fn call(name: &str) -> ToolCall {
        ToolCall {
            call_id: name.to_string(),
            name: name.to_owned(),
            arguments: "{}".into(),
            status: None,
        }
    }

    #[test]
    fn mixed_control_batches_never_dispatch_tools() {
        let rules = policy(Phase::Work);
        for name in [
            "ask_coordinator",
            "submit_result",
            "recall_history",
            "plan_tasks",
            "review_changes",
        ] {
            assert!(
                rules.classify(&[call(name), call("write_file")]).is_err(),
                "{name}"
            );
            assert!(
                rules.classify(&[call("write_file"), call(name)]).is_err(),
                "{name}"
            );
        }
        assert!(matches!(
            rules.classify(&[call("ask_coordinator")]),
            Ok(Action::Ask(3, _))
        ));
        assert!(matches!(
            rules.classify(&[call("read_file"), call("write_file")]),
            Ok(Action::Tools)
        ));
    }

    #[test]
    fn context_summary_and_plan_each_have_a_distinct_recovery_path() {
        let write = [call("write_file")];
        assert!(policy(Phase::ContextOnly).classify(&write).is_err());
        assert!(matches!(
            policy(Phase::Summary).classify(&write),
            Ok(Action::RejectSummary)
        ));
        let replan = policy(Phase::Replan);
        assert!(replan.classify(&write).is_err());
        assert!(matches!(
            replan.classify(&[call("plan_tasks")]),
            Ok(Action::Plan)
        ));
    }

    #[cfg(feature = "delivery")]
    #[test]
    fn final_review_allows_only_a_single_verdict() {
        let verdict = policy(Phase::Review(Review::VerdictOnly));
        assert!(
            verdict
                .classify(&[call("read_file"), call("review_changes")])
                .is_err()
        );
        assert!(verdict.classify(&[call("write_file")]).is_err());
        // 缺失裁决也交由审查处理器记录失败，不能退回普通回答。
        assert!(matches!(verdict.classify(&[]), Ok(Action::Review(_))));
        assert!(matches!(
            verdict.classify(&[call("review_changes")]),
            Ok(Action::Review(_))
        ));
    }
}
