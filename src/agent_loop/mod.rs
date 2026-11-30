mod step;

use crate::{
    agent::Agent,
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
    model: &'a str,
    instructions: String,
    tools: tools::TurnTools,
    project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    conversation_id: Option<i64>,
}

/// 普通回合和委派回合共用同一套模型并发额度与工具连接。
pub(crate) struct TurnRunner<'a> {
    pub(crate) client: &'a ModelClient,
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
        Ok(TurnContext {
            model: &agent.settings.model,
            instructions: agent.settings.model_instructions(),
            tools: self
                .registry
                .turn(agent.id, &agent.settings.memory, workspace_root)?,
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
        let context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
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
        loop {
            match self.run_step(context, history).await? {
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
        let parent_id = parent.conversation_id.ok_or("子任务不能再次委派")?;
        let agent =
            block_in_place(|| self.store.agent(task.agent_id)).map_err(|e| e.to_string())?;
        let child = self
            .prepare(&agent, parent.project, None)
            .map_err(|e| e.to_string())?;
        let mut history = MessageHistory::default();
        // 直接等待子任务，取消父回合时这个 future 一起释放。
        let result = Box::pin(self.run_turn(&child, &mut history, &task.task))
            .await
            .map_err(|e| e.to_string())?;
        let conversation_id = block_in_place(|| {
            self.store.save_child(
                parent_id,
                request.call_id,
                task.agent_id,
                &task.task,
                history.messages(),
            )
        })
        .map_err(|e| e.to_string())?;
        Ok(json!({ "conversation_id": conversation_id, "agent_id": task.agent_id, "result": result }).to_string())
    }
}
