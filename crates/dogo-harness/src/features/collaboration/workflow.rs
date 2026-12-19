//! 固定流程、动态规划、批量委派共享调度与交付逻辑。规划成功后才创建节点，
//! 所有分支完成后才允许合并，实际发布由回合结束时的 Publication 负责。
use crate::events::step_log::StepLog;
mod attempt;
mod inputs;
mod merge;
mod planning;
mod schedule;

use super::team;
use crate::runtime::turn::{ChildResult, ChildSpace, ChildTask, TurnContext, TurnRunner};
use crate::{
    agent::{Stage, Workflow},
    tools, workspace,
};
use serde_json::json;
use std::collections::BTreeMap;

use dogo_agent::{EventSink, Result, ToolCall, ToolOutput};

/// 会话规划携带原始目标和历史摘要。并行委派的输入和事件来自当步的工具调用。
pub(crate) enum PlanSource<'a> {
    Conversation {
        input: &'a str,
        dialogue: &'a str,
    },
    Delegation {
        calls: &'a [ToolCall],
        events: &'a dyn EventSink,
    },
}

/// 同一组任务只读取请求上下文。调度期间不能替换主助手的工作目录。
struct PlanContext<'a> {
    runner: &'a TurnRunner<'a>,
    lead: &'a TurnContext<'a>,
    snapshot: &'a tools::ToolSnapshot,
    source: PlanSource<'a>,
}

impl PlanContext<'_> {
    fn delegation(&self, index: usize) -> Option<(&ToolCall, &dyn EventSink)> {
        match self.source {
            PlanSource::Delegation { calls, events } => calls.get(index).map(|call| (call, events)),
            PlanSource::Conversation { .. } => None,
        }
    }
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
}

impl Assignment {
    fn complete(self, child: ChildResult) -> CompletedNode {
        let label = if self.role.is_some() {
            "临时助手"
        } else {
            "固定助手"
        };
        let description = format!(
            "\n第 {} 组 · 任务 {} · {}（{label}）\n{}\n",
            self.depth,
            self.index + 1,
            self.name,
            child.answer
        );
        CompletedNode {
            assignment: self,
            child,
            description,
        }
    }
}

struct CompletedPlan {
    nodes: BTreeMap<usize, CompletedNode>,
    stages: Vec<Stage>,
    batches: BTreeMap<i64, workspace::WorkspaceBatch>,
}

impl TurnRunner<'_> {
    pub(crate) async fn run_workflow(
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
        if !self.resources.features.collaboration
            && (!saved.is_empty()
                || workflow.is_some()
                || team::requested_plan(
                    input,
                    &snapshot,
                    lead.preferences,
                    matches!(workflow, Some(Workflow::Automatic)),
                )?
                .is_some())
        {
            return Err("功能 collaboration 已关闭，请启用后重启服务".into());
        }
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
        if !self.resources.features.delivery && plan.iter().any(|stage| stage.check.is_some()) {
            return Err("功能 delivery 已关闭，请启用后重启服务".into());
        }
        let (_, handoff) = self
            .execute_plan(
                lead,
                &snapshot,
                &plan,
                PlanSource::Conversation { input, dialogue },
            )
            .await?;
        lead.handoff = handoff;
        lead.staged = true;
        Ok(())
    }

    pub(crate) async fn parallel_delegates(
        &self,
        parent: &mut TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> Result<Vec<ToolOutput>> {
        let skipped = |reason: &str| {
            calls
                .iter()
                .map(|call| ToolOutput::not_executed(call, reason))
                .collect()
        };
        let mut stages = Vec::new();
        for (i, call) in calls.iter().enumerate() {
            let task = match snapshot.delegation(&call.arguments) {
                Ok(task) => task,
                Err(reason) => {
                    return Ok(skipped(&format!("并行委派参数无效，整组未执行：{reason}")));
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
            return Ok(skipped(
                "本轮已有委派任务图。请根据已有结果汇总，或另开一轮继续并行处理。",
            ));
        }
        let (children, _) = self
            .execute_plan(
                parent,
                snapshot,
                &stages,
                PlanSource::Delegation { calls, events },
            )
            .await?;
        parent.staged = true;
        if children.len() != calls.len() {
            return Err("委派结果数量与请求不匹配".into());
        }
        Ok(children
            .iter()
            .zip(stages)
            .zip(calls)
            .map(|((result, stage), call)| {
                let receipt = json!({
                    "conversation_id": result.id,
                    "agent_id": stage.agent_id,
                    "result": result.answer,
                    "merged": true,
                });
                let output = ToolOutput::completed(call, receipt.to_string());
                events.emit(dogo_agent::Event::ToolFinished(&output));
                output
            })
            .collect())
    }

    pub(super) async fn execute_plan(
        &self,
        lead: &mut TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        plan: &[Stage],
        source: PlanSource<'_>,
    ) -> Result<(Vec<ChildResult>, String)> {
        self.preflight(lead, plan, snapshot)?;
        let context = PlanContext {
            runner: self,
            lead,
            snapshot,
            source,
        };
        let completed = context.schedule(plan).await?;
        self.merge_plan(lead, snapshot, completed).await
    }
}
