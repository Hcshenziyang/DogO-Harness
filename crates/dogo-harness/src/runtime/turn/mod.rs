//! 第 5 站：把一条用户消息交给助手。从 runtime/worker.rs 进来，先读 run_conversation，再读 run_turn。
//! 用户问一次算一轮（Turn）。模型先查单价、再算总价、最后回答，就在这一轮里走了三步（Step）。
use crate::agent::Policy;
use crate::agent::SettingsExt;
mod children;
pub(crate) mod step;

use crate::project::Pending;
pub(crate) use crate::project::Publication;
pub(crate) use children::{ChildResult, ChildSpace, ChildTask};

use crate::{
    agent::{Agent, Preferences, Workflow},
    llm::ModelClient,
    project::Project,
    session::{Conversation, MessageHistory},
    store::SqliteStore,
    tools,
};
use dogo_ai::{Completion, Pricing, Result};

// ************************************************************************
// 一、这一轮要带着哪些数据？
// ************************************************************************

/// 每个助手回合都有自己的上下文，保存选用的模型、指令和工具等。每次请求模型前还会重新确认可用工具。
/// 第一阶段仍携带少量协作与交付状态，避免为目录整理引入新的抽象层。
pub(crate) struct TurnContext<'a> {
    pub(crate) agent_id: i64,
    pub(crate) model: &'a str,
    pub(crate) preferences: &'a Preferences,
    pub(crate) handoff: String,
    /// 本轮开始前已有多少条消息。保存断点时从这里往后取，只保存本轮新增的部分。
    pub(crate) offset: usize,
    pub(crate) node: Option<usize>,
    pub(crate) delivery: Option<crate::features::delivery::Delivery>,
    pub(crate) owner: Option<i64>,
    pub(crate) ancestors: Vec<i64>,
    pub(crate) max_depth: usize,
    pub(crate) staged: bool,
    pub(crate) context_only: bool,
    pub(crate) review: bool,
    pub(crate) review_files: std::collections::BTreeSet<String>,
    pub(crate) pending: Option<Pending>,

    pub(crate) instructions: String,
    pub(crate) tools: tools::TurnTools,
    pub(crate) project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    pub(crate) conversation_id: Option<i64>,
}

/// worker.rs 创建的执行者。主助手和受委派的助手共用模型连接和工具资源。
pub(crate) struct TurnRunner<'a> {
    pub(crate) run_id: i64,
    pub(crate) workflow: Option<&'a Workflow>,
    pub(crate) workspace: Option<crate::workspace::Workspace>,
    pub(crate) cancel: std::sync::Arc<crate::cancellation::RunCancellation>,
    pub(crate) client: &'a ModelClient,
    pub(crate) partial: &'a std::sync::Mutex<String>,
    pub(crate) commentary: &'a std::sync::Mutex<String>,
    pub(crate) steering: &'a crate::session::Steering,
    pub(crate) approvals: Option<std::sync::Arc<tools::ApprovalGate>>,
    pub(crate) observation: std::sync::Arc<crate::events::RunObservation>,
    pub(crate) resources: &'a tools::ToolResources,
    pub(crate) store: &'a SqliteStore,
}

/// 只有实际到达暂停点才产生此信号。仅收到暂停请求时，模型、存储等错误仍按失败处理。
#[derive(Debug)]
pub(crate) struct Paused;

impl std::fmt::Display for Paused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("已按请求暂停，当前步骤已结束")
    }
}
impl std::error::Error for Paused {}

impl TurnRunner<'_> {
    pub(crate) fn check_pause(&self) -> Result<()> {
        if self.store.paused(self.run_id)? {
            return Err(Paused.into());
        }
        Ok(())
    }

    pub(crate) fn workspace_id(&self) -> Option<i64> {
        self.workspace.as_ref().map(|workspace| workspace.id)
    }

    // ************************************************************************
    // 二、记录模型用量
    // ************************************************************************
    /// 收到模型回复后，由 step.rs 的 record_completion调用。保存用量及按供应商报价计算的费用。
    pub(crate) fn record_usage(&self, step: i64, reply: &Completion, bytes: usize) -> Result<()> {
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

    // ************************************************************************
    // 三、开始一轮对话
    // ************************************************************************
    /// 先为整个回合选好助手、工作目录和工具。后面 Session::prepare 会为每一步组装模型输入。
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

    /// worker.rs 从这里进入。返回更新后的对话和可能需要提交的文件变更，交给 worker 保存。
    pub(crate) async fn run_conversation(
        &self,
        agent: &Agent,
        mut conversation: Conversation,
        user_input: &str,
    ) -> Result<(Conversation, Option<Publication>)> {
        // 第 1 步：根据本轮助手和会话所属项目创建上下文。
        let mut context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
        // 第 2 步：指定了协作流程、已有任务节点或输入以 $ 开头时，先进入工作流处理。
        let nodes = self.store.nodes(self.run_id)?;
        if !self.resources.features.collaboration && (self.workflow.is_some() || !nodes.is_empty())
        {
            return Err("功能 collaboration 已关闭，请启用后重启服务".into());
        }
        if self.workflow.is_some() || !nodes.is_empty() || user_input.trim_start().starts_with('$')
        {
            if self.workflow.is_some() && context.preferences.plan().as_ref() != self.workflow {
                return Err("排队期间协作流程已变更，请核对后重新发送".into());
            }
            // 只有助手允许共享对话时，才截取历史内容传给工作流。
            let dialogue = if context.preferences.share_dialogue {
                crate::features::collaboration::dialogue::visible_excerpt(
                    &conversation.history,
                    context.preferences.history_turns,
                )
            } else {
                String::new()
            };
            self.run_workflow(&mut context, user_input, &dialogue, self.workflow)
                .await?;
        }
        // 第 3 步：普通聊天直接走到这里。run_turn 会把本轮新增的消息写进 conversation.history。
        self.run_turn(&mut context, &mut conversation.history, user_input)
            .await?;
        // 如果还有待提交的改动，连同工具一起交回 worker.rs。普通文字回答通常没有这部分。
        let publication = context.pending.take().map(|pending| Publication {
            pending,
            tools: context.tools,
        });
        Ok((conversation, publication))
    }

    // ************************************************************************
    // 四、把消息接到历史后面，进入通用循环
    // ************************************************************************
    /// 先记住本轮从哪里开始。step.rs 保存执行进度时会用到这个位置。
    async fn run_turn(
        &self,
        context: &mut TurnContext<'_>,
        history: &mut MessageHistory,
        input: &str,
    ) -> Result<String> {
        context.offset = history.messages().len();
        let restored = if context.conversation_id.is_some() && !context.staged {
            crate::session::restore_messages(self.store.restore_exchange(self.run_id)?)
        } else {
            vec![]
        };
        // 新任务追加用户原话。恢复任务已有本轮记录，直接接上，避免重复追加同一个问题。
        if restored.is_empty() {
            history.add_user(input)
        } else {
            history.add_output(restored);
            context.instructions.push_str("\n此任务已从断点恢复，已返回结果的操作不得重复执行。未执行的操作如仍有需要应重新申请授权。");
        }
        // 下一站是 runtime/turn/step/mod.rs。它创建 Session，再调用 dogo_agent::run_with_events。
        step::run(self, context, history, input).await
    }
}
