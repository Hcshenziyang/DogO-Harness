mod step;
mod workflow;

use crate::{
    agent::{Agent, Preferences, Workflow},
    conversation::{Conversation, MessageHistory},
    llm::ModelClient,
    project::Project,
    store::SqliteStore,
    tools,
};
use serde_json::json;
use std::error::Error;
use step::StepOutcome;
use tokio::task::block_in_place;

// ******************************** 单次用户回合 ********************************

/// 一轮执行中保持固定的模型、指令和工作目录。工具授权在每次模型请求前取快照。
struct TurnContext<'a> {
    agent_id: i64,
    model: &'a str,
    preferences: &'a Preferences,
    handoff: String,
    staged: bool,
    instructions: String,
    tools: tools::TurnTools,
    project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    conversation_id: Option<i64>,
}

/// 普通回合和委派回合共用同一套模型并发额度与工具连接。
pub(crate) struct TurnRunner<'a> {
    pub(crate) run_id: i64,
    pub(crate) workflow: Option<&'a Workflow>,
    pub(crate) workspace_id: Option<i64>,
    pub(crate) cancel: std::sync::Arc<tools::RunCancellation>,
    pub(crate) remaining_steps: std::sync::atomic::AtomicUsize,
    pub(crate) client: &'a ModelClient,
    pub(crate) partial: &'a std::sync::Mutex<String>,
    pub(crate) commands: Option<std::sync::Arc<tools::CommandGate>>,
    pub(crate) registry: &'a tools::AgentToolRegistry,
    pub(crate) store: &'a SqliteStore,
}

impl TurnRunner<'_> {
    fn prepare<'a>(
        &self,
        agent: &'a Agent,
        project: Option<&'a Project>,
        conversation_id: Option<i64>,
    ) -> Result<TurnContext<'a>, Box<dyn Error>> {
        let workspace_root = project.and_then(|project| project.workspace_root.clone());
        let mut tools = self.registry.turn(
            agent.id,
            &agent.settings.memory,
            workspace_root,
            conversation_id.and(self.commands.clone()),
            self.cancel.clone(),
        )?;
        tools.workspace = project.map(|p| p.id).zip(self.workspace_id);
        tools.preferences = agent.settings.preferences.clone();
        Ok(TurnContext {
            agent_id: agent.id,
            model: &agent.settings.model,
            instructions: agent.settings.model_instructions(),
            preferences: &agent.settings.preferences,
            handoff: String::new(),
            staged: false,
            tools,
            project,
            conversation_id,
        })
    }

    pub(crate) async fn run_conversation(
        &self,
        agent: &Agent,
        mut conversation: Conversation,
        user_input: &str,
    ) -> Result<Conversation, Box<dyn Error>> {
        let mut context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
        let cap = context.preferences.step_limit;
        if cap > 0 {
            self.remaining_steps
                .fetch_min(cap, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(workflow) = self.workflow {
            if context.preferences.plan().as_ref() != Some(workflow) {
                return Err("排队期间协作流程已变更，请核对后重新发送".into());
            }
            let dialogue = if context.preferences.share_dialogue {
                conversation
                    .history
                    .visible_excerpt(context.preferences.history_turns)
            } else {
                String::new()
            };
            self.run_workflow(&mut context, user_input, &dialogue, workflow)
                .await?;
        }
        self.run_turn(&context, &mut conversation.history, user_input)
            .await?;
        Ok(conversation)
    }

    /// 一个 Turn 接收一次输入，始终用同一个上下文推进 Step，直到模型给出最终答复。
    async fn run_turn(
        &self,
        context: &TurnContext<'_>,
        history: &mut MessageHistory,
        input: &str,
    ) -> Result<String, Box<dyn Error>> {
        history.add_user(input);
        let mut steps = 0;
        let mut failures = step::RepeatedFailure::default();
        loop {
            steps += 1;
            if context.preferences.step_limit > 0 && steps > context.preferences.step_limit {
                return Err("达到助手设置的模型步数上限".into());
            }
            self.remaining_steps
                .try_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |remaining| {
                        if context.conversation_id.is_none() && remaining <= 1 {
                            None
                        } else {
                            remaining.checked_sub(1)
                        }
                    },
                )
                .map_err(|_| "达到本次任务的模型步数上限")?;
            match self
                .run_step(context, history, input, &mut failures)
                .await?
            {
                StepOutcome::Continue => continue,
                StepOutcome::Finished(answer) => return Ok(answer),
            }
        }
    }

    async fn delegate(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        request: &tools::ToolRequest<'_>,
    ) -> Result<String, String> {
        let task = snapshot.delegation(request.arguments)?;
        let child = self
            .run_child(
                parent,
                snapshot,
                request.call_id,
                task.agent_id,
                &task.task,
                false,
                ChildSpace::Shared,
            )
            .await?;
        Ok(
            json!({"conversation_id":child.id,"agent_id":task.agent_id,"result":child.answer})
                .to_string(),
        )
    }

    async fn run_child(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        call_id: &str,
        agent_id: i64,
        task: &str,
        read_only: bool,
        space: ChildSpace,
    ) -> Result<ChildResult, String> {
        let parent_id = parent.conversation_id.ok_or("子任务不能再次委派")?;
        if !snapshot.permits_agent(agent_id)
            || !self
                .store
                .agent(parent.agent_id)
                .map_err(|e| e.to_string())?
                .settings
                .preferences
                .permits(agent_id)
        {
            return Err("协作助手未授权或已取消授权".into());
        }
        let agent = block_in_place(|| self.store.agent(agent_id)).map_err(|e| e.to_string())?;
        let mut child = self
            .prepare(&agent, parent.project, None)
            .map_err(|e| e.to_string())?;
        if !self
            .store
            .tool_policy(parent.agent_id)
            .map_err(|e| e.to_string())?
            .delegate_task
        {
            return Err("委派授权已撤销".into());
        }
        child.tools.inherit(parent.agent_id, snapshot, read_only);
        if let ChildSpace::Isolated(root) = space {
            child.staged = true;
            child.tools.isolate(root);
            child.instructions.push_str("\n若你的任务无法完成，或审查发现必须阻止写回的问题，调用 block_merge 并给出原因。返回普通结论表示本步骤完成，允许继续。");
            child.instructions.push_str(if read_only {
                "\n本步骤只读。核对你看到的快照，不要尝试写入。"
            } else {
                "\n你在独立工作副本内操作。仅修改分配给你的文件，返回改动与验证结果，主助手会合并。"
            });
        }
        let mut history = MessageHistory::default();
        // 直接等待子任务，取消父回合时这个 future 一起释放。
        let result = Box::pin(self.run_turn(&child, &mut history, task))
            .await
            .map_err(|e| e.to_string())?;
        let conversation_id = block_in_place(|| {
            self.store
                .save_child(parent_id, call_id, agent_id, task, history.messages())
        })
        .map_err(|e| e.to_string())?;
        Ok(ChildResult {
            id: conversation_id,
            answer: result,
            changes: child.tools.proposals()?,
        })
    }
}

enum ChildSpace {
    Shared,
    Isolated(Option<String>),
}

struct ChildResult {
    id: i64,
    answer: String,
    changes: Vec<tools::Proposal>,
}
