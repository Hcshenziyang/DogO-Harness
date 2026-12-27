//! 第 5 站：把一条用户消息交给助手。从 runtime/worker.rs 进来，先读 run_conversation，再读 run_turn。
//! 用户问一次算一轮（Turn）。模型先查单价、再算总价、最后回答，就在这一轮里走了三步（Step）。
use crate::agent::SettingsExt;
mod assistance;
mod children;
pub(crate) use assistance::{Assistance, Invitation};
mod policy;
mod project_task;
mod step;
pub use policy::{OutputGuard, Reply, StepControls, StepPrompt, WorkflowPolicy};
pub use step::{Progress, StepProgress, StepResult};

pub(crate) use crate::project::Publication;
pub use crate::{context::window, events::step_log::StepLog, project::Pending};
pub use children::{ChildResult, ChildSpace, ChildTask};

use crate::{
    agent::{Agent, Preferences, Workflow},
    events::RunObserver,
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
/// 只保存本次回合的执行状态，策略在编译时按需接入。
pub struct TurnContext<'a> {
    pub agent_id: i64,
    pub model: &'a str,
    pub preferences: &'a Preferences,
    pub handoff: String,
    /// 本轮开始前已有多少条消息。保存断点时从这里往后取，只保存本轮新增的部分。
    pub(crate) offset: usize,
    /// 已加载的历史和恢复记录在模型侧需要按当前功能重新筛选。
    pub(crate) prior_messages: usize,
    pub node: Option<usize>,
    pub guard: Option<Box<dyn OutputGuard>>,
    pub(crate) owner: Option<i64>,
    pub(crate) ancestors: Vec<i64>,
    pub(crate) max_depth: usize,
    pub staged: bool,
    pub context_only: bool,
    /// Some 表示当前仅复核候选副本。空集合仍需裁决，但没有指定必读的文件。
    pub review_files: Option<std::collections::BTreeSet<String>>,
    pub pending: Option<Pending>,

    pub instructions: String,
    pub tools: tools::TurnTools,
    pub(crate) project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    pub conversation_id: Option<i64>,
}

/// worker.rs 创建的执行者。主助手和受委派的助手共用模型连接和工具资源。
pub struct TurnRunner<'a> {
    pub(super) assistance: &'a Assistance,
    pub(super) task: Option<super::tasks::TaskSpec>,
    pub(crate) service: &'a std::sync::Arc<super::RunService>,
    pub(super) delegated: Option<super::delivery::Delegated>,
    pub(crate) notifications: Vec<serde_json::Value>,
    pub(crate) conversation_id: i64,
    pub(crate) compression: Option<crate::context::Factory>,
    pub(crate) permission_mode: Option<crate::tools::LivePermissionMode>,
    pub(crate) policy: Option<&'static dyn WorkflowPolicy>,
    pub(crate) images: &'a [String],
    pub run_id: i64,
    pub workflow: Option<&'a Workflow>,
    pub(crate) workspace: Option<crate::workspace::Workspace>,
    pub(crate) cancel: std::sync::Arc<crate::cancellation::RunCancellation>,
    pub(crate) client: &'a ModelClient,
    pub(crate) partial: &'a std::sync::Mutex<String>,
    pub(crate) commentary: &'a std::sync::Mutex<String>,
    pub(crate) steering: &'a crate::session::Steering,
    pub(crate) approvals: Option<std::sync::Arc<tools::ApprovalGate>>,
    pub(crate) observation: std::sync::Arc<crate::events::RunObservation>,
    pub(crate) resources: &'a tools::ToolResources,
    pub store: &'a SqliteStore,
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
    /// 本轮当前模式。执行中切换后，下一步立刻按新模式取快照。
    pub(crate) fn permission_mode(&self) -> Option<crate::tools::PermissionMode> {
        self.permission_mode.as_ref().map(|live| live.get())
    }

    /// 让嵌套回合的步骤审计归属当前尝试，等待和取消均跟随原 future。
    pub async fn in_step<F: std::future::Future>(&self, step: i64, task: F) -> F::Output {
        crate::events::step_log::WORKER_STEP.scope(step, task).await
    }

    pub(crate) fn observer(&self) -> RunObserver {
        self.observation.observer()
    }
    pub fn has_approvals(&self) -> bool {
        self.approvals.is_some()
    }
    pub fn cancellation(&self) -> &crate::cancellation::RunCancellation {
        &self.cancel
    }
    pub fn check_pause(&self) -> Result<()> {
        if self.store.paused(self.run_id)? {
            return Err(Paused.into());
        }
        Ok(())
    }

    pub fn workspace_id(&self) -> Option<i64> {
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
        tools.set_permission_mode(self.permission_mode.clone());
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
            prior_messages: 0,
            node: None,
            guard: None,
            owner: conversation_id,
            ancestors: vec![],
            max_depth: agent.settings.preferences.max_depth.max(1),
            staged: false,
            context_only: false,
            review_files: None,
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
        resume_flow: bool,
    ) -> Result<(Conversation, Option<Publication>)> {
        // 第 1 步：根据本轮助手和会话所属项目创建上下文。
        let mut context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
        if let Some(task) = &self.task {
            self.run_project_task(&mut context, &mut conversation.history, user_input, task)
                .await?;
            return Ok((conversation, None));
        }
        if let Some(d) = &self.delegated {
            context.tools.inherit_async(d.parent, d.read);
            context.ancestors.push(d.parent);
            context
                .instructions
                .push_str("\n本次为异步只读咨询。仅处理指定任务，不写入、不再次委派。");
        }
        // 第 2 步：仅显式流程、恢复节点或可用的流程型技能需要额外编排。
        let requested = self.workflow.is_some() || resume_flow;
        if requested || user_input.trim_start().starts_with('$') {
            let snapshot = context
                .tools
                .snapshot(tools::ToolScope::WithDelegation)
                .await?;
            if requested || snapshot.invokes_workflow(user_input) {
                if self.permission_mode() == Some(tools::PermissionMode::ReadOnly) {
                    return Err("只读模式不可运行协作流程".into());
                }
                let policy = self.policy.ok_or("当前构建不支持流程型技能或任务")?;
                policy
                    .prepare(
                        self,
                        &mut context,
                        user_input,
                        &conversation.history,
                        snapshot,
                    )
                    .await?;
            }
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
        context.prior_messages = context.offset + restored.len();
        // 新任务追加用户原话。恢复任务已有本轮记录，直接接上，避免重复追加同一个问题。
        if restored.is_empty() {
            if context.conversation_id.is_some() && !self.images.is_empty() {
                history.add_output(vec![serde_json::json!({"type":"message","role":"user","content":input,"dogo_images":self.images})]);
            } else {
                history.add_user(input)
            }
        } else {
            let note = tools::resume_note(
                self.store,
                self.conversation_id,
                self.run_id,
                context.agent_id,
                &restored,
            )?;
            history.add_output(restored);
            context.instructions.push_str("\n此任务已从断点恢复，已返回结果的操作不得重复执行。未执行的操作如仍有需要应重新申请授权。");
            context.instructions.push_str(&note);
        }
        // 统一汇总开始前先等首批成员。等待期间追加的分工与引导能直接进入第一次主模型请求。
        if context.conversation_id.is_some() {
            self.wait_for_opinions().await?;
        }
        // 下一站是 runtime/turn/step/mod.rs。它创建 Session，再调用 dogo_agent::run_with_events。
        step::run(self, context, history, input).await
    }
}
