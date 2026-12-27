//! 共享委派和隔离任务在这里构造子回合，统一复核父子授权、限制深度并保存子会话。
//! 分工策略由插件提供，宿主负责隔离、取消传播和子会话记录。
use super::{TurnContext, TurnRunner};
use crate::agent::Policy;

use crate::{
    agent::{Agent, Stage},
    session::MessageHistory,
    tools, workspace,
};
use dogo_agent::ToolError;
use tokio::task::block_in_place;

pub struct ChildTask<'a> {
    pub call_id: &'a str,
    pub agent: &'a Agent,
    pub stage: &'a Stage,
    pub task: &'a str,
    pub space: ChildSpace,
}

pub enum ChildSpace {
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
pub struct ChildResult {
    pub id: i64,
    pub answer: String,
    pub changes: Vec<workspace::Proposal>,
}

impl TurnRunner<'_> {
    /// 基础委派和流程节点共用目标解析，真正运行前还会按最新授权复核。
    pub fn fixed_agent(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        id: i64,
    ) -> Result<Agent, ToolError> {
        if !snapshot.permits_agent(id) {
            return Err(ToolError::not_executed("只能委派给已授权的固定助手"));
        }
        let agent = self
            .store
            .agent(id)
            .map_err(|e| ToolError::Fatal(e.into()))?;
        if !lead.preferences.permits_target(id, &agent.settings.model) {
            return Err(ToolError::not_executed("协作成员或模型授权已变化"));
        }
        Ok(agent)
    }

    pub async fn run_child(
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
        if !temporary && stage.agent_id != Some(agent_id) {
            return Err(ToolError::not_executed("委派目标与执行助手不一致"));
        }
        if matches!(space, ChildSpace::Shared) && (!read_only || temporary || stage.check.is_some())
        {
            return Err(ToolError::not_executed(
                "共享目录只允许固定助手进行只读咨询",
            ));
        }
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
        } = &space
        {
            let policy = self
                .policy
                .ok_or_else(|| ToolError::not_executed("隔离任务需要流程策略"))?;
            policy
                .validate_stage(stage)
                .map_err(ToolError::not_executed)?;
            if let Some((space, source)) = scope {
                child.tools.workspace = Some(crate::workspace::Workspace {
                    id: *space,
                    root: source.clone(),
                });
            }
            child.node = (*node > 0).then_some(*node);
            child.review_files.clone_from(review);
            child.staged = true;
            child.tools.isolate(root.clone());
            policy.configure_child(&mut child, stage, &space);
        } else {
            child
                .instructions
                .push_str("\n本次为只读咨询。只回答收到的任务，不执行写入或再次委派。");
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
        child.tools.check_delegation().map_err(ToolError::failed)?;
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
