//! 执行单个回合，管理模型用量和断点。委派、工作流和交付分别拥有独立的执行边界。
use crate::agent::Policy;
use crate::agent::SettingsExt;
mod children;
mod delivery;
mod publication;
mod step;
mod team;
mod workflow;

use children::{ChildResult, ChildSpace, ChildTask};
use publication::Pending;
pub(crate) use publication::Publication;

use crate::{
    agent::{Agent, Preferences, Workflow},
    conversation::{Conversation, MessageHistory},
    llm::ModelClient,
    project::Project,
    store::SqliteStore,
    tools,
};
use dogo_ai::{Completion, Pricing, Result};

// ******************************** 单次用户回合 ********************************

/// 一轮执行中保持固定的模型、指令和工作目录。工具授权在每次模型请求前取快照。
struct TurnContext<'a> {
    agent_id: i64,
    model: &'a str,
    preferences: &'a Preferences,
    handoff: String,
    offset: usize,
    node: Option<usize>,
    delivery: Option<delivery::Delivery>,
    owner: Option<i64>,
    ancestors: Vec<i64>,
    max_depth: usize,
    staged: bool,
    context_only: bool,
    review: bool,
    review_files: std::collections::BTreeSet<String>,
    pending: Option<Pending>,

    instructions: String,
    tools: tools::TurnTools,
    project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    conversation_id: Option<i64>,
}

/// 普通回合和委派回合共用同一套模型并发名额与工具连接。
pub(crate) struct TurnRunner<'a> {
    pub(crate) run_id: i64,
    pub(crate) workflow: Option<&'a Workflow>,
    pub(crate) workspace: Option<crate::workspace::Workspace>,
    pub(crate) cancel: std::sync::Arc<crate::cancellation::RunCancellation>,
    pub(crate) client: &'a ModelClient,
    pub(crate) partial: &'a std::sync::Mutex<String>,
    pub(crate) steering: &'a crate::conversation::Steering,
    pub(crate) approvals: Option<std::sync::Arc<tools::ApprovalGate>>,
    pub(crate) resources: &'a tools::ToolResources,
    pub(crate) store: &'a SqliteStore,
}

impl TurnRunner<'_> {
    fn workspace_id(&self) -> Option<i64> {
        self.workspace.as_ref().map(|workspace| workspace.id)
    }

    fn record_usage(&self, step: i64, reply: &Completion, bytes: usize) -> Result<()> {
        let provider = reply
            .model
            .strip_prefix("gateway/")
            .and_then(|r| r.split_once('/'))
            .map(|p| p.0)
            .unwrap_or_default();
        let prices = self
            .client
            .catalog
            .read()
            .unwrap()
            .managed
            .get(provider)
            .map(|p| Pricing {
                input: p.input_price,
                output: p.output_price,
            });
        let data = reply.meter(bytes, prices);
        self.store.add_usage(step, provider, &reply.model, &data)?;
        Ok(())
    }

    fn prepare<'a>(
        &self,
        agent: &'a Agent,
        project: Option<&'a Project>,
        conversation_id: Option<i64>,
    ) -> Result<TurnContext<'a>> {
        let mut tools = self.resources.turn(
            agent,
            self.workspace.clone(),
            self.approvals.clone(),
            self.cancel.clone(),
        )?;
        tools.track(self.run_id);
        tools.project = project.map(|p| p.id);
        tools.preferences = agent.settings.preferences.clone();
        let instructions = agent.settings.model_instructions();
        Ok(TurnContext {
            agent_id: agent.id,
            model: &agent.settings.model,
            instructions,
            preferences: &agent.settings.preferences,
            handoff: String::new(),
            offset: 0,
            node: None,
            delivery: None,
            owner: conversation_id,
            ancestors: vec![],
            max_depth: agent.settings.preferences.max_depth.max(1),
            staged: false,
            context_only: false,
            review: false,
            review_files: Default::default(),
            pending: None,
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
    ) -> Result<(Conversation, Option<Publication>)> {
        let mut context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
        if self.workflow.is_some()
            || !self.store.nodes(self.run_id)?.is_empty()
            || user_input.trim_start().starts_with('$')
        {
            if self.workflow.is_some() && context.preferences.plan().as_ref() != self.workflow {
                return Err("排队期间协作流程已变更，请核对后重新发送".into());
            }
            let dialogue = if context.preferences.share_dialogue {
                crate::conversation::visible_excerpt(
                    &conversation.history,
                    context.preferences.history_turns,
                )
            } else {
                String::new()
            };
            self.run_workflow(&mut context, user_input, &dialogue, self.workflow)
                .await?;
        }
        self.run_turn(&mut context, &mut conversation.history, user_input)
            .await?;
        let publication = context.pending.take().map(|pending| Publication {
            pending,
            tools: context.tools,
        });
        Ok((conversation, publication))
    }

    /// 一个 Turn 接收一次输入，始终用同一个上下文推进 Step，直到模型给出最终答复。
    async fn run_turn(
        &self,
        context: &mut TurnContext<'_>,
        history: &mut MessageHistory,
        input: &str,
    ) -> Result<String> {
        context.offset = history.messages().len();
        let restored = if context.conversation_id.is_some() && !context.staged {
            self.store.restore_exchange(self.run_id)?
        } else {
            vec![]
        };
        if restored.is_empty() {
            history.add_user(input)
        } else {
            history.add_output(restored);
            context.instructions.push_str("\n此任务已从断点恢复，已返回结果的操作不得重复执行。未执行的操作如仍有需要应重新申请授权。");
        }
        step::run(self, context, history, input).await
    }
}
