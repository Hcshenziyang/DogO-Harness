//! 一次推理只处在一种阶段。先检查整批调用，再允许进入有副作用的执行器。
//! 快照管资源授权，这里只管当前阶段允许的动作。
use super::{StepResult, ToolCall, review::Review};
use crate::tools::DELEGATE_TASK;

#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub number: usize,
    pub limit: usize,
}
impl Budget {
    pub fn last(self) -> bool {
        self.limit > 0 && self.number >= self.limit
    }
    pub fn room_for_verdict(self) -> bool {
        self.limit == 0 || self.number + 1 < self.limit
    }
}

pub(super) enum Phase {
    Work,
    ContextOnly,
    Summary,
    PlanOnly { retry: bool },
    Review(Review),
}

pub(super) struct StepPolicy {
    pub phase: Phase,
    pub budget: Budget,
    pub plan_limit: usize,
    pub ask_node: Option<usize>,
    pub can_submit: bool,
    pub recall: bool,
}

pub(super) enum Action<'a> {
    Answer,
    RejectSummary,
    Plan,
    Evidence(&'a ToolCall),
    Review(&'a Review),
    Submit(&'a ToolCall),
    Block(&'a ToolCall),
    Ask(usize, &'a ToolCall),
    Recall(&'a ToolCall),
    Tools,
}

impl StepPolicy {
    pub fn classify<'a>(&'a self, calls: &'a [ToolCall]) -> StepResult<Action<'a>> {
        use Action::*;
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
            Phase::Summary if !calls.is_empty() => return Ok(RejectSummary),
            Phase::PlanOnly { retry } => {
                if *retry && !only("plan_tasks") {
                    return Err("重新规划仍未收到单独的 plan_tasks，本批操作未执行".into());
                }
                // 点名分工时隐藏了其余入口。保留一次修正计划的机会，不执行附带的写入。
                if !calls.is_empty() {
                    return Ok(Plan);
                }
            }
            Phase::Review(review) => {
                if review.collecting() {
                    let call = single.ok_or("独立审查应单独提交原文依据，本批操作未执行")?;
                    if call.name != "record_evidence" {
                        return Err("独立审查尚未提交原文依据，停止写回".into());
                    }
                    return Ok(Evidence(call));
                }
                if review.exclusive() && !only("review_changes") {
                    if review.independent() {
                        return Err("独立审查完成取证后只可提交单独裁决，本批操作未执行".into());
                    }
                    if !calls.is_empty() {
                        return Err("已读完候选改动，当前仅可单独提交裁决，本批操作未执行".into());
                    }
                }
                // 裁决缺失、过早或和其他调用混发时，审查处理器会记录失败，整批不执行。
                if calls.is_empty() || has("review_changes") {
                    return Ok(Action::Review(review));
                }
            }
            _ => {}
        }
        if calls.is_empty() {
            return Ok(Answer);
        }
        if self.budget.last()
            && calls.iter().any(|c| {
                !matches!(
                    c.name.as_str(),
                    "block_merge" | "review_changes" | "submit_result"
                )
            })
        {
            return Err("临时助手已到交接步骤，额外操作未执行".into());
        }
        if let Some(block) = calls.iter().find(|c| c.name == "block_merge") {
            return Ok(Block(block));
        }
        if has("submit_result") {
            let call = single.ok_or("请在其他工具执行完成后单独交接，本批操作未执行")?;
            if !self.can_submit {
                return Err("当前步骤不可使用临时助手交接，审查必须提交明确裁决".into());
            }
            return Ok(Submit(call));
        }
        if self.plan_limit > 0 && (has("plan_tasks") || has(DELEGATE_TASK)) {
            return Ok(Plan);
        }
        if let Some(call) = single {
            match (call.name.as_str(), self.ask_node) {
                ("ask_coordinator", Some(node)) => return Ok(Ask(node, call)),
                ("recall_history", _) if self.recall => return Ok(Recall(call)),
                _ => {}
            }
        }
        if calls.iter().any(|c| {
            matches!(
                c.name.as_str(),
                "review_changes"
                    | "record_evidence"
                    | "plan_tasks"
                    | "ask_coordinator"
                    | "recall_history"
            )
        }) {
            return Err("控制调用必须在当前阶段获得授权并单独提交，本批操作未执行".into());
        }
        Ok(Tools)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(phase: Phase) -> StepPolicy {
        StepPolicy {
            phase,
            budget: Budget {
                number: 1,
                limit: 0,
            },
            plan_limit: 0,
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
            "record_evidence",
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
        assert!(matches!(
            policy(Phase::PlanOnly { retry: false }).classify(&write),
            Ok(Action::Plan)
        ));
        assert!(
            policy(Phase::PlanOnly { retry: true })
                .classify(&write)
                .is_err()
        );
        let mut last = policy(Phase::Work);
        last.budget.limit = 1;
        assert!(last.classify(&write).is_err());
        assert!(matches!(last.classify(&[]), Ok(Action::Answer)));
    }

    #[test]
    fn evidence_requires_one_call_then_an_exclusive_verdict() {
        let collect = policy(Phase::Review(Review::Collect));
        assert!(collect.classify(&[]).is_err());
        assert!(collect.classify(&[call("review_changes")]).is_err());
        assert!(matches!(
            collect.classify(&[call("record_evidence")]),
            Ok(Action::Evidence(_))
        ));
        let verdict = policy(Phase::Review(Review::Verdict {
            independent: true,
            exclusive: true,
            conflict: true,
        }));
        assert!(
            verdict
                .classify(&[call("read_file"), call("review_changes")])
                .is_err()
        );
        assert!(verdict.classify(&[]).is_err());
        assert!(matches!(
            verdict.classify(&[call("review_changes")]),
            Ok(Action::Review(_))
        ));
    }
}
