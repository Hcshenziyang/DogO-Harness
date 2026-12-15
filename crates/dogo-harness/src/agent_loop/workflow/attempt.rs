//! 一次节点尝试。先匹配已完成的交接，再准备副本。取得节点版本后才允许实际运行。
use super::{
    Assignment, ChildResult, ChildSpace, ChildTask, CompletedNode, PlanContext, Result,
    inputs::{Revision, Workspaces},
    receipts::Recovery,
    schedule::Dependencies,
};
use crate::steps::StepLog;
use crate::{
    agent::{Agent, Stage},
    store::{Node, StepKind},
    workspace,
};
use serde_json::json;
use std::{collections::BTreeMap, path::Path, sync::atomic::Ordering, time::Duration};
use tokio::task::block_in_place;

pub(super) enum Start {
    Reused(Box<CompletedNode>),
    Reload,
    Run(Box<Attempt>),
}

pub(super) struct Attempt {
    step: i64,
    assignment: Assignment,
    worker: Agent,
    stage: Stage,
    prompt: String,
    call: String,
    space: ChildSpace,
    revision: Option<Revision>,
    copy_id: usize,
}

pub(super) struct AttemptResult {
    pub assignment: Assignment,
    pub step: i64,
    pub result: std::result::Result<(ChildResult, String), String>,
}

impl PlanContext<'_> {
    pub(super) fn start(
        &self,
        node: &Node,
        deps: &Dependencies,
        completed: &BTreeMap<usize, CompletedNode>,
        spaces: &mut Workspaces,
        round: usize,
    ) -> Result<Start> {
        let stage = &node.stage;
        let runner = self.runner;
        let index = node.number - 1;
        let mut input = spaces.prepare(self, stage, deps, completed)?;
        let worker = runner.worker(self.lead, self.snapshot, stage)?;
        let mut role = stage.temporary.clone();
        if let Some(role) = &mut role {
            role.skills = worker.settings.preferences.skills.clone();
        }
        let assignment = Assignment {
            index,
            depth: deps.depth,
            space: input.space,
            agent: worker.id,
            name: worker.settings.name.clone(),
            role,
            // 保留返工前的真实输入。恢复草稿只影响当前隔离副本，不能改变文件变化检查的基线。
            check: stage.check.clone(),
            base: input.batch.clone(),
        };

        let receipt = match self.recover(
            node,
            &worker.settings,
            &input.original,
            &input.previous,
            || {
                deps.all
                    .iter()
                    .map(|d| completed[d].legacy_receipt.as_deref())
                    .collect()
            },
        )? {
            Recovery::Existing { child, legacy } => {
                return Ok(Start::Reused(Box::new(assignment.complete(child, legacy))));
            }
            Recovery::Pending(receipt) => receipt,
        };
        if runner.remaining_steps.load(Ordering::Relaxed) <= 1 {
            return Err("步骤上限不足以执行协作任务并汇总".into());
        }
        let revision = input.restore_draft(self, node, &receipt, assignment.base.as_ref())?;
        let prompt = input.prompt(self, node, &worker)?;
        let check_input = match &stage.check {
            Some(check) => assignment
                .base
                .as_ref()
                .ok_or("交付检查缺少工作区基线")?
                .input_text(Path::new(&check.path)),
            None => None,
        };
        let readable = runner
            .store
            .effective_tools(worker.id, self.lead.tools.project)?
            .read_file;
        let copy_id = node.number + round * 8;
        let git = self.lead.preferences.git_worktrees;
        let root = block_in_place(|| {
            input
                .batch
                .as_ref()
                .filter(|_| readable)
                .map(|b| b.checkout_for(copy_id, &runner.cancel, git))
                .transpose()
        })?;
        let call = self
            .calls
            .get(index)
            .map(|c| c.call_id.to_owned())
            .unwrap_or_else(|| {
                format!(
                    "workflow-{}-{}-{}",
                    runner.run_id,
                    node.number,
                    node.attempt + 1
                )
            });
        let source = input.batch.as_ref().map(|b| b.root());
        let detail = json!({
            "stage":node.number,"group":deps.depth,"parallel_count":deps.width,"agent":assignment.name,
            "depends_on":deps.direct.iter().map(|d|d+1).collect::<Vec<_>>(),"temporary":stage.temporary.is_some(),
            "model":worker.settings.model,"skills":worker.settings.preferences.skills,
            "task":stage.task,"read_only":stage.read_only,"workspace":root,"source":source,
            "workspace_id":input.space,"attempt":node.attempt+1,"git":git
        });
        let step = runner.store.begin_step(
            runner.run_id,
            worker.id,
            StepKind::Tool,
            "workflow_stage",
            Some(&call),
            Some(&detail.to_string()),
        )?;
        if !runner
            .store
            .start_node(runner.run_id, node, step, &receipt.key)?
        {
            runner
                .store
                .update_step(step, "not_executed", Some("排队期间任务已调整"))?;
            return Ok(Start::Reload);
        }
        let space = ChildSpace::Isolated {
            root,
            review: input.review,
            node: node.number,
            scope: source.map(|s| (input.space, s.to_owned())),
            check_input,
        };
        Ok(Start::Run(Box::new(Attempt {
            step,
            assignment,
            worker,
            stage: stage.clone(),
            prompt,
            call,
            space,
            revision,
            copy_id,
        })))
    }

    pub(super) async fn run_attempt(&self, attempt: Attempt) -> AttemptResult {
        let Attempt {
            step,
            assignment,
            worker,
            stage,
            prompt,
            call,
            space,
            revision,
            copy_id,
        } = attempt;
        let checkout = match &space {
            ChildSpace::Isolated { root, .. } if self.lead.preferences.git_worktrees => {
                root.clone()
            }
            _ => None,
        };
        let task = self.runner.run_child(
            self.lead,
            self.snapshot,
            ChildTask {
                call_id: &call,
                agent: &worker,
                stage: &stage,
                task: &prompt,
                space,
            },
        );
        let stop = async {
            loop {
                if self
                    .runner
                    .store
                    .node_signal(self.runner.run_id, assignment.index + 1)
                    .map_or(true, |s| s.0)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        };
        let child = tokio::select! {
            biased;
            _=stop=>Err("用户停止此任务".into()),
            value=crate::steps::WORKER_STEP.scope(step,task)=>value,
        };
        let result = child.and_then(|child| {
            if let Some(Revision { path, before }) = revision {
                let valid = matches!(child.changes.as_slice(), [edit]
                    if edit.path == path && edit.content.as_ref().is_some_and(|s| s != &before));
                if !valid {
                    return Err("自动返工必须且只能修改指定交付文件，已停止写回".into());
                }
            }
            let commit = if let Some(root) = checkout {
                let sha =
                    block_in_place(|| workspace::commit_copy(Path::new(&root), "Task result"))
                        .map_err(|e| format!("副本提交失败：{e}"))?;
                format!(" · codex/task-{copy_id} · {sha}")
            } else {
                String::new()
            };
            Ok((child, commit))
        });
        AttemptResult {
            assignment,
            step,
            result,
        }
    }
}
