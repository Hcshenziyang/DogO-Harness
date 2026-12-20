//! 一次节点尝试。先匹配已完成的交接，再准备副本。取得节点版本后才允许实际运行。
use super::{
    Assignment, ChildResult, ChildSpace, ChildTask, CompletedNode, PlanContext, Result,
    inputs::{Revision, Workspaces},
    schedule::Dependencies,
};
use dogo_agent::{Event, ToolError};
use dogo_harness::agent::{Agent, Stage};
use dogo_harness::runtime::turn::StepLog;
use dogo_storage::{Node, StepKind, workspace};
use serde_json::json;
use std::{collections::BTreeMap, path::Path, time::Duration};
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

        let fingerprint = input.fingerprint(stage, &worker)?;
        if node.status == "completed" {
            let saved = runner
                .store
                .node_result(runner.run_id, node.number, &fingerprint)?
                .ok_or_else(|| {
                    format!(
                        "任务 {} 的基线或助手设置已变化，不能复用旧结果，请核对并重新发起",
                        node.number
                    )
                })?;
            let child = serde_json::from_value(saved)?;
            return Ok(Start::Reused(Box::new(assignment.complete(child))));
        }
        let revision = input.restore_draft(self, node, &fingerprint, assignment.base.as_ref())?;
        let prompt = input.prompt(self, node, &worker)?;
        #[cfg(feature = "delivery")]
        let check_input = match &stage.check {
            Some(check) => assignment
                .base
                .as_ref()
                .ok_or("交付检查缺少工作区基线")?
                .input_text(Path::new(&check.path)),
            None => None,
        };
        let readable = runner.store.tool_policy(worker.id)?.read_file;
        let copy_id = node.number + round * 8;
        let git = self.lead.preferences.git_worktrees;
        let root = block_in_place(|| {
            input
                .batch
                .as_ref()
                .filter(|_| readable)
                .map(|b| b.checkout_for(copy_id, runner.cancellation(), git))
                .transpose()
        })?;
        let call = self
            .delegation(index)
            .map(|(call, _)| call.call_id.clone())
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
            .start_node(runner.run_id, node, step, &fingerprint)?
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
            #[cfg(feature = "delivery")]
            check_input,
            #[cfg(not(feature = "delivery"))]
            check_input: None,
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

    pub(super) async fn run_attempt(&self, attempt: Attempt) -> Result<AttemptResult> {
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
        let task = async {
            if let Some((request, events)) = self.delegation(assignment.index) {
                events.emit(Event::ToolStarted(request));
            }
            self.runner
                .run_child(
                    self.lead,
                    self.snapshot,
                    ChildTask {
                        call_id: &call,
                        agent: &worker,
                        stage: &stage,
                        task: &prompt,
                        space,
                    },
                )
                .await
        };
        let stop = async {
            loop {
                match self
                    .runner
                    .store
                    .node_signal(self.runner.run_id, assignment.index + 1)
                {
                    Ok((false, _)) => tokio::time::sleep(Duration::from_millis(80)).await,
                    Ok((true, _)) => break Ok(()),
                    Err(error) => break Err(error),
                }
            }
        };
        let child = tokio::select! {
            biased;
            status = stop => {
                status?;
                Err("用户停止此任务".into())
            }
            value = self.runner.in_step(step, task) => match value {
                Ok(child) => Ok(child),
                Err(ToolError::RespondToModel { message, .. }) => Err(message),
                // 必要记录失败时中止整个调度，不能当作可返工的节点错误。
                Err(ToolError::Fatal(error)) => return Err(error),
            },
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
        Ok(AttemptResult {
            assignment,
            step,
            result,
        })
    }
}
