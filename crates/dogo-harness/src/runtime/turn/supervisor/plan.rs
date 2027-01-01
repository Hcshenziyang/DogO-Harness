//! 在线只解析名称和编号。执行侧在用户指令仍然有效时，才取出材料并保存本次计划。
use super::{
    Action, Branch, CHECK_ASSIGNMENT, Decision, MessageHistory, Result, Supervisor, TurnContext,
    TurnRunner, Value, Wake, bundles::Groups, handoff, json,
};

#[derive(serde::Serialize)]
pub(super) struct Resolved {
    #[serde(flatten)]
    pub(super) decision: Decision,
    #[serde(skip)]
    pub(super) dialogue_action: Option<&'static str>,
    #[serde(skip)]
    groups: Groups,
    #[serde(skip)]
    groups_changed: bool,
    #[serde(skip)]
    branch_groups: Vec<Groups>,
}

impl Resolved {
    pub(super) fn new(decision: Decision, wake: &Wake<'_>, main: &Groups) -> Result<Self> {
        Self::validate(decision, &wake.directory, &wake.materials, main)
    }
    pub(super) fn validate(
        decision: Decision,
        directory: &super::bundles::Directory,
        materials: &[handoff::Source],
        main: &Groups,
    ) -> Result<Self> {
        let empty = Groups::default();
        let prior = if matches!(decision.action, Action::Assign | Action::Review) {
            &empty
        } else {
            main
        };
        let groups = directory.resolve(prior, decision.groups.as_ref())?;
        handoff::validate_refs(decision.materials.as_deref().unwrap_or_default(), materials)?;
        let branch_groups = decision
            .jobs
            .iter()
            .map(|job| {
                handoff::validate_refs(&job.materials, materials)?;
                directory.resolve(&empty, job.groups.as_ref())
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            decision,
            dialogue_action: None,
            groups_changed: &groups != prior,
            groups,
            branch_groups,
        })
    }
}

/// 正文只存活到分工结束，不参与序列化或下次调度。
pub(super) struct Execution {
    pub decision: Decision,
    pub groups: Groups,
    pub materials: Vec<Value>,
    pub branches: Vec<Branch>,
}

impl Supervisor {
    pub(super) fn commit_plan(
        &mut self,
        runner: &TurnRunner<'_>,
        ctx: &mut TurnContext<'_>,
        resolved: Resolved,
        catalog: Vec<handoff::Source>,
        history: Option<&MessageHistory>,
        observation: Value,
    ) -> Result<Execution> {
        let Resolved {
            mut decision,
            dialogue_action,
            groups,
            groups_changed,
            branch_groups,
        } = resolved;
        let temporary = matches!(decision.action, Action::Assign | Action::Review);
        let messages = history.map(MessageHistory::messages).unwrap_or_default();
        if decision.action == Action::Replace && messages.len() <= ctx.offset {
            return Err("无法定位当前任务".into());
        }
        let selected = decision.materials.as_deref().unwrap_or_default();
        let materials = if temporary {
            handoff::extract(selected, &catalog, messages)?
        } else {
            Vec::new()
        };
        let mut branches: Vec<Branch> = decision
            .jobs
            .iter()
            .zip(branch_groups)
            .map(|(job, groups)| {
                Ok(Branch {
                    groups,
                    materials: handoff::extract(&job.materials, &catalog, messages)?,
                })
            })
            .collect::<Result<_>>()?;
        let s = &mut self.state;
        if let Some(history) = history {
            ctx.exchange_len = history.messages().len().saturating_sub(ctx.offset);
        }
        let mut changed_source = false;
        if let Some(change) = &decision.resources {
            if change.targets.is_some() {
                s.notified = false;
            }
            changed_source = s.allocate(runner, ctx, change)?;
            if changed_source {
                for branch in &mut branches {
                    branch.materials.clear();
                }
            }
        }

        if !temporary {
            s.groups = groups.clone();
            ctx.groups = groups.clone();
        }
        if decision.action == Action::Replace {
            let start = messages.len() - ctx.offset;
            s.handoff.start = Some(start);
            if !changed_source {
                s.handoff.generation += 1;
            }
            ctx.handoff_start = Some(start);
            // 文件读取记录和上一执行者的截图不能跨交接继承。
            ctx.instructions.clone_from(&ctx.execution_rules);
            ctx.tools.track(runner.run_id);
            ctx.tools.take_frame();
            s.review = None;
            s.verification = None;
            s.stage = None;
            s.directive = format!(
                "\n从新上下文接手。先核对工作区与已执行操作。调度分工服从用户要求，不授予权限：{}",
                decision.message
            );
        }
        if !changed_source
            && (decision.action == Action::Replace
                || (decision.action == Action::Redirect && decision.materials.is_some()))
        {
            s.handoff.select(selected, &catalog, messages);
        }
        if dialogue_action.is_none() {
            s.last_reason = decision.reason.clone();
            s.wake = std::mem::take(&mut decision.wake);
            // 只消费本次唤醒的临时回执。已采纳的简报由任务事件重建，跨检查与恢复保留。
            s.report = None;
        }
        if let Some(learning) = decision.learning {
            s.dialogue.learning = learning;
        }
        let mut event = json!({"event":if dialogue_action.is_some() {"dialogue"}else{"decision"},"ordinal":s.decisions,"observation":observation,
                "action":dialogue_action.map_or_else(||json!(decision.action),|a|json!(a)),"reason":decision.reason,"message":decision.message,
                "mode":decision.mode,"batches":decision.batches,"resources":decision.resources,
                "assignment_model":decision.model,"assignment_effort":decision.effort,
                "execution_policy":s.execution_policy,
                "groups":groups, "groups_changed":groups_changed,"branch_groups":branches.iter().map(|b|&b.groups).collect::<Vec<_>>(),
                "materials":decision.materials,"generation":s.handoff.generation,
                "jobs":decision.jobs,"parallelism":decision.parallelism,
                "expected":decision.expected,"wake":s.wake,"policy":self.policy.version});
        if let Some(board) = &decision.board {
            runner.store.set_discussion_board(runner.run_id, board)?;
        }
        decision.record_knowledge(&mut event);
        decision.stage_writes(runner, s.revision, &mut event);
        let message = &decision.message;
        if matches!(decision.action, Action::Limit | Action::Restore) {
            s.limit = decision.mode;
            s.limit_reason = s.limit.map(|_| decision.reason.clone());
            ctx.tools.set_limit(s.limit);
            s.directive = format!("\n调度已调整执行范围，受阻时汇报。{message}");
        }
        if matches!(decision.action, Action::Assign | Action::Parallel) {
            // 在调度记录和工具之间持久化恢复提示。暂停或崩溃也不能自动重放分工。
            s.assigned = true;
            if decision.writable_assignment() {
                s.handoff.dirty = true;
                s.handoff.stale_before = messages.len();
                s.stage = None;
                s.critical = true;
                s.verification = None;
            }
            s.directive = CHECK_ASSIGNMENT.into();
        }
        if decision.action == Action::Redirect {
            s.directive = format!(
                "\n本轮运行调度建议（服从用户最新要求，不授予权限）：{}",
                message
            );
        }
        self.save(runner, event)?;

        Ok(Execution {
            decision,
            groups,
            materials,
            branches,
        })
    }
}
