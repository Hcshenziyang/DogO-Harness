//! 共享委派和隔离任务在这里构造子回合，统一复核父子授权、限制深度并保存子会话。
//! 第一阶段仍直接衔接协作成员构造和交付规则，避免为目录迁移另建中介抽象。
use super::{TurnContext, TurnRunner};
use crate::agent::Policy;
use crate::features::delivery;
use crate::{
    agent::{Agent, Stage},
    session::MessageHistory,
    tools, workspace,
};
use dogo_agent::{ToolCall, ToolError};
use serde_json::json;
use tokio::task::block_in_place;

pub(crate) struct ChildTask<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) agent: &'a Agent,
    pub(crate) stage: &'a Stage,
    pub(crate) task: &'a str,
    pub(crate) space: ChildSpace,
}

pub(crate) enum ChildSpace {
    Shared,
    // Some(files) denotes a reviewer. Checked handoffs must be inspected on
    // this particular copy, independently of the author and other reviewers.
    Isolated {
        root: Option<String>,
        review: Option<std::collections::BTreeSet<String>>,
        node: usize,
        scope: Option<(i64, String)>,
        check_input: Option<std::sync::Arc<str>>,
    },
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ChildResult {
    pub(crate) id: i64,
    pub(crate) answer: String,
    pub(crate) changes: Vec<workspace::Proposal>,
}

impl TurnRunner<'_> {
    pub(super) async fn delegate(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        request: &ToolCall,
    ) -> Result<String, ToolError> {
        let task = snapshot
            .delegation(&request.arguments)
            .map_err(ToolError::not_executed)?;
        let stage = Stage::fixed(task.agent_id, task.task);
        let worker = self.worker(parent, snapshot, &stage)?;
        let child = self
            .run_child(
                parent,
                snapshot,
                ChildTask {
                    call_id: &request.call_id,
                    agent: &worker,
                    stage: &stage,
                    task: &stage.task,
                    space: ChildSpace::Shared,
                },
            )
            .await?;
        Ok(
            json!({"conversation_id":child.id,"agent_id":task.agent_id,"result":child.answer})
                .to_string(),
        )
    }

    pub(crate) async fn run_child(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,

        child_task: ChildTask<'_>,
    ) -> Result<ChildResult, ToolError> {
        let ChildTask {
            call_id,
            agent,
            stage,
            task,
            space,
        } = child_task;
        let parent_id = parent
            .owner
            .ok_or_else(|| ToolError::Fatal("缺少主会话".into()))?;
        let read_only = stage.read_only;
        let agent_id = agent.id;
        let temporary = stage.temporary.is_some();
        if parent.ancestors.len() >= parent.max_depth
            || parent.ancestors.contains(&agent_id)
            || (agent_id == parent.agent_id && !temporary)
        {
            return Err(ToolError::not_executed("超出委派层级或出现循环依赖"));
        }
        if !temporary && !snapshot.permits_agent(agent_id) {
            return Err(ToolError::not_executed("协作助手未授权或已取消授权"));
        }
        let current = block_in_place(|| self.store.agent(parent.agent_id))
            .map_err(|e| ToolError::Fatal(e.into()))?;
        current
            .settings
            .preferences
            .validate_stage(stage)
            .map_err(ToolError::not_executed)?;
        if !temporary
            && !current
                .settings
                .preferences
                .permits_target(agent_id, &agent.settings.model)
        {
            return Err(ToolError::not_executed("协作助手未授权或已取消授权"));
        }
        let mut child = self
            .prepare(agent, parent.project, None)
            .map_err(ToolError::Fatal)?;
        child.tools.delegated = true;
        if !self
            .store
            .tool_policy(parent.agent_id)
            .map_err(|e| ToolError::Fatal(e.into()))?
            .delegate_task
        {
            return Err(ToolError::not_executed("委派授权已撤销"));
        }
        child.owner = Some(parent_id);
        if let Some(mut role) = stage.temporary.clone() {
            role.skills = agent.settings.preferences.skills.clone();
            child.tools.temporary = Some(role);
        }
        child.delivery = stage.check.as_ref().map(|check| delivery::Delivery {
            rule: check.for_handoff(),
            before: match &space {
                ChildSpace::Shared => None,
                ChildSpace::Isolated { check_input, .. } => check_input.clone(),
            },
        });
        if let Some(delivery) = &child.delivery {
            child.instructions.push_str(&format!("\n交付前必须在副本保存文件。按以下规则检查交付文件：{}。长度上限为 0 表示不限，filter 只统计匹配的字符。只修改指定文件。",json!(delivery.rule)));
        }
        child.ancestors = parent.ancestors.clone();
        child.ancestors.push(parent.agent_id);
        child.max_depth = parent.max_depth.min(child.preferences.max_depth.max(1));
        child.tools.inherit(
            parent.agent_id,
            snapshot,
            read_only || parent.conversation_id.is_none(),
        );
        if parent.conversation_id.is_none() {
            child.tools.isolate(snapshot.source().map(str::to_owned));
            child
                .instructions
                .push_str("\n你是下一级只读顾问，无权修改文件、调用外部工具或发布结果。");
        }
        if let ChildSpace::Isolated {
            root,
            review,
            node,
            scope,
            ..
        } = space
        {
            if let Some((space, source)) = scope {
                child.tools.workspace = Some(crate::workspace::Workspace {
                    id: space,
                    root: source,
                });
            }
            child.node = (node > 0).then_some(node);
            child.review = review.is_some();
            child.review_files = review.unwrap_or_default();
            child.staged = true;
            child.tools.isolate(root);
            child
                .instructions
                .push_str("\n你只负责当前步骤，交付后会自动流转。");
            if stage.temporary.as_ref().is_some_and(|r| !r.ask_user) {
                child.instructions.push_str("\n独立完成分工，事实判断必须有依据。遵守指定的交付格式，未指定时才补充假设和未决事项。");
            }
            child.context_only = stage.uses_only_context();
            if child.context_only {
                child
                    .instructions
                    .push_str("\n本步骤只使用提供的材料和交接内容，直接用文字交付结果。");
            } else {
                child
                    .instructions
                    .push_str("\n合并由核心助手复核决定，不要询问用户是否可以合并。");
                if !temporary {
                    child
                        .instructions
                        .push_str("若任务无法完成或存在阻塞问题，调用 block_merge 给出原因。");
                } else if !child.review {
                    child.instructions.push_str("任务完成后调用工具 submit_result，设置 status 为 completed，summary 提供分工要求的结果。无法完成则调用同一工具，status 为 blocked，summary 说明原因。");
                }
                child.instructions.push_str(if child.review {
                    "\n本步骤只读，请核实当前候选副本后提交审查结论。"
                } else if read_only {
                    "\n本步骤只读。如果用户已经在消息中提供材料，直接依据该材料完成任务，无需查找文件。只有分工要求核实项目内容时才读取文件。"
                } else {
                    "\n你在独立工作副本内操作。仅修改分配给你的文件。"
                });
            }
        }
        let mut history = MessageHistory::default();
        // 直接等待子任务，取消父回合时这个 future 一起释放。
        let result = self
            .run_turn(&mut child, &mut history, task)
            .await
            .map_err(|error| {
                // 子助手自身失败可交回父助手，必要记录写入失败则必须停止整轮。
                if error.is::<super::Paused>()
                    || error.is::<rusqlite::Error>()
                    || error.is::<workspace::JournalError>()
                {
                    ToolError::Fatal(error)
                } else {
                    ToolError::failed(error.to_string())
                }
            })?;
        child.tools.check_temporary().map_err(ToolError::failed)?;
        let conversation_id = block_in_place(|| {
            self.store
                .save_child(parent_id, call_id, agent_id, task, history.messages())
        })
        .map_err(|e| ToolError::Fatal(e.into()))?;
        Ok(ChildResult {
            id: conversation_id,
            answer: result,
            changes: child.tools.proposals().map_err(ToolError::failed)?,
        })
    }
}
