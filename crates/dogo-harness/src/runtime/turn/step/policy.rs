//! 一次推理只处在一种阶段。先检查整批调用，再允许进入有副作用的执行器。
//! 快照管资源授权，这里只管当前阶段允许的动作。
use super::{StepResult, ToolCall};
use crate::features::delivery::Review;
use crate::tools::DELEGATE_TASK;

pub(crate) enum Phase {
    Work,
    ContextOnly,
    Summary,
    Replan,
    Review(Review),
}

pub(crate) struct StepPolicy {
    pub(crate) phase: Phase,
    pub(crate) can_plan: bool,
    pub(crate) ask_node: Option<usize>,
    pub(crate) can_submit: bool,
    pub(crate) recall: bool,
}

pub(super) enum Action<'a> {
    Answer,
    RejectSummary,
    Plan,
    Review(&'a Review),
    Submit(&'a ToolCall),
    Block(&'a ToolCall),
    Ask(usize, &'a ToolCall),
    Recall(&'a ToolCall),
    Tools,
}

impl StepPolicy {
    pub(super) fn classify<'a>(&'a self, calls: &'a [ToolCall]) -> StepResult<Action<'a>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(phase: Phase) -> StepPolicy {
        StepPolicy {
            phase,
            can_plan: false,
            ask_node: Some(3),
            can_submit: false,
            recall: true,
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
