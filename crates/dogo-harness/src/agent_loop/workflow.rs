//! 固定流程、动态规划、批量委派共享调度与交付逻辑。规划成功后才创建节点，
//! 所有分支完成后才允许合并，实际发布由回合结束时的 Publication 负责。
use crate::steps::StepLog;
mod attempt;
mod inputs;
mod merge;
mod planning;
mod receipts;
mod schedule;

use super::{ChildResult, ChildSpace, ChildTask, TurnContext, TurnRunner, team};
use crate::{
    agent::{Stage, Workflow},
    tools, workspace,
};
use serde_json::json;
use std::collections::BTreeMap;

use dogo_ai::Result;

/// 同一组任务只读取请求上下文。调度期间不能替换主助手的工作目录。
struct PlanContext<'a> {
    runner: &'a TurnRunner<'a>,
    lead: &'a TurnContext<'a>,
    snapshot: &'a tools::ToolSnapshot,
    input: &'a str,
    dialogue: &'a str,
    calls: &'a [tools::ToolRequest<'a>],
}

/// 已完成节点的所有材料绑定在一起。复用和实际执行走同一个构造入口。
struct Assignment {
    index: usize,
    depth: usize,
    space: i64,
    agent: i64,
    name: String,
    role: Option<crate::agent::Temporary>,
    check: Option<crate::agent::OutputCheck>,
    base: Option<workspace::WorkspaceBatch>,
}

struct CompletedNode {
    assignment: Assignment,
    child: ChildResult,
    description: String,
    legacy_receipt: Option<String>,
}

impl Assignment {
    fn complete(self, child: ChildResult, legacy: bool) -> CompletedNode {
        let label = if self.role.is_some() {
            "临时助手"
        } else {
            "固定助手"
        };
        let prefix = format!(
            "\n第 {} 组 · 任务 {} · {}",
            self.depth,
            self.index + 1,
            self.name
        );
        let description = format!("{prefix}（{label}）\n{}\n", child.answer);
        let legacy_receipt = legacy.then(|| format!("{prefix}\n{}\n", child.answer));
        CompletedNode {
            assignment: self,
            child,
            description,
            legacy_receipt,
        }
    }
}

struct CompletedPlan {
    nodes: BTreeMap<usize, CompletedNode>,
    stages: Vec<Stage>,
    batches: BTreeMap<i64, workspace::WorkspaceBatch>,
}

impl TurnRunner<'_> {
    pub(super) async fn run_workflow(
        &self,
        lead: &mut TurnContext<'_>,
        input: &str,
        dialogue: &str,
        workflow: Option<&Workflow>,
    ) -> Result<()> {
        let snapshot = lead
            .tools
            .snapshot(tools::ToolScope::WithDelegation)
            .await?;
        let saved = self.store.nodes(self.run_id)?;
        let plan = if !saved.is_empty() {
            saved.into_iter().map(|n| n.stage).collect()
        } else if let Some((name, stages)) = team::requested_plan(
            input,
            &snapshot,
            lead.preferences,
            matches!(workflow, Some(Workflow::Automatic)),
        )? {
            let step = self.store.begin_step(
                self.run_id,
                lead.agent_id,
                crate::store::StepKind::Plan,
                "skill_workflow",
                None,
                Some(&name),
            )?;
            self.store.update_step(
                step,
                "completed",
                Some(&format!("已读取 {} 项任务", stages.len())),
            )?;
            stages
        } else if let Some(Workflow::Fixed(stages)) = workflow {
            stages.clone()
        } else if workflow.is_some() {
            self.split(lead, &snapshot, input, dialogue).await?
        } else {
            return Ok(());
        };
        let (_, handoff) = self
            .execute_plan(lead, &snapshot, &plan, input, dialogue, &[])
            .await?;
        lead.handoff = handoff;
        lead.staged = true;
        Ok(())
    }

    pub(super) async fn parallel_delegates(
        &self,
        parent: &mut TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        calls: &[tools::ToolRequest<'_>],
    ) -> Result<Vec<String>> {
        let mut stages = Vec::new();
        for (i, call) in calls.iter().enumerate() {
            let task = match snapshot.delegation(call.arguments) {
                Ok(task) => task,
                Err(reason) => {
                    return Ok(vec![
                            json!({"error":format!("并行委派参数无效，整组未执行：{reason}")})
                                .to_string();
                            calls.len()
                        ]);
                }
            };
            stages.push(Stage {
                parallel: i > 0,
                ..Stage::fixed(task.agent_id, task.task)
            });
        }
        // A prior ad-hoc graph may hold reviewed results or an interrupted publication.
        // Never label those as results for a later set of tool calls.
        if !self.store.nodes(self.run_id)?.is_empty() {
            return Ok(vec![json!({"error":"本轮已有委派任务图。请根据已有结果汇总，或另开一轮继续并行处理。"}).to_string();calls.len()]);
        }
        let (children, _) = self
            .execute_plan(parent, snapshot, &stages, "", "", calls)
            .await?;
        parent.staged = true;
        Ok(children.iter().zip(stages).map(|(result,stage)|json!({"conversation_id":result.id,"agent_id":stage.agent_id,"result":result.answer,"merged":true}).to_string()).collect())
    }

    pub(super) async fn execute_plan(
        &self,
        lead: &mut TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        plan: &[Stage],
        input: &str,
        dialogue: &str,
        calls: &[tools::ToolRequest<'_>],
    ) -> Result<(Vec<ChildResult>, String)> {
        self.preflight(lead, plan, snapshot)?;
        let context = PlanContext {
            runner: self,
            lead,
            snapshot,
            input,
            dialogue,
            calls,
        };
        let completed = context.schedule(plan).await?;
        self.merge_plan(lead, snapshot, completed).await
    }
}
