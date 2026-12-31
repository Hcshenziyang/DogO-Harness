//! 第 5 站：把一条用户消息交给助手。从 runtime/worker.rs 进来，先读 run_conversation，再读 run_turn。
//! 用户问一次算一轮（Turn）。模型先查单价、再算总价、最后回答，就在这一轮里走了三步（Step）。
use crate::agent::SettingsExt;
mod resources;
mod step;
pub(super) mod supervisor;
pub struct StepPrompt {
    pub instructions: String,
    pub definitions: Vec<serde_json::Value>,
    pub recall: bool,
    pub commentary: bool,
}
pub use step::StepResult;

pub use crate::events::step_log::StepLog;

use crate::{
    agent::{Agent, Preferences},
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
/// 个人调度策略由本次运行的 Supervisor 保存。
pub struct TurnContext<'a> {
    pub agent_id: i64,
    pub model: &'a str,
    allocation: resources::Allocation,
    groups: supervisor::bundles::Groups,
    pub(crate) handoff_start: Option<usize>,
    image_bound: bool,
    controller_model: Option<String>,
    scoped_history: bool,
    pub(crate) coordinated: bool,
    auto_reads: usize,
    metrics: crate::context::Metrics,
    compactions: usize,
    cause: Option<&'static str>,
    pub preferences: &'a Preferences,
    /// 本轮开始前已有多少条消息。保存断点时从这里往后取，只保存本轮新增的部分。
    pub(crate) offset: usize,
    /// 已加载的历史和恢复记录在模型侧需要按当前功能重新筛选。
    pub(crate) prior_messages: usize,
    pub(crate) task_goal: String,
    pub(crate) execution_rules: String,
    // 只随本次执行的无工具验收请求发送，调度检查和跨轮断点都不持有这份信息。
    checks: Vec<serde_json::Value>,
    pub(crate) acceptance: Option<String>,
    task_round: i64,

    pub instructions: String,
    pub tools: tools::TurnTools,
}

/// worker.rs 创建的执行者。执行、调度和复查共用推理并发上限。
pub struct TurnRunner<'a> {
    pub(in crate::runtime) workspaces: supervisor::workspaces::Registry,
    pub(crate) service: &'a std::sync::Arc<super::RunService>,
    pub(crate) notifications: Vec<serde_json::Value>,
    pub(crate) conversation_id: i64,
    pub(crate) project_id: Option<i64>,
    pub(crate) compression: Option<crate::context::Factory>,
    pub(crate) permission_mode: Option<crate::tools::LivePermissionMode>,
    pub(crate) pin_model: bool,
    pub(crate) images: &'a [String],
    pub run_id: i64,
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

impl<'r> TurnRunner<'r> {
    /// 等待空闲名额也是安全暂停点。已发出的请求和已开始的工具仍在原边界收尾。
    async fn model_slot(&self, model: &str) -> Result<crate::llm::ModelRequest<'r>> {
        tokio::select! {
            biased;
            _ = self.steering.pause_requested() => Err(Paused.into()),
            slot = self.client.request(self.conversation_id, model, self.project_id, false) => Ok(slot),
        }
    }

    pub fn check_pause(&self) -> Result<()> {
        if self.store.paused(self.run_id)? {
            return Err(Paused.into());
        }
        Ok(())
    }

    // ************************************************************************
    // 二、记录模型用量
    // ************************************************************************
    /// 收到模型回复后，由 step.rs 的 record_completion调用。保存用量及按供应商报价计算的费用。
    pub(crate) fn record_usage(&self, step: i64, reply: &Completion, bytes: usize) -> Result<()> {
        self.service.measure(Some(step), reply, bytes)?;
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
        let scope = self
            .client
            .history_scope(&agent.settings.model, self.workspace.as_ref().map(|w| w.id));
        let task = self
            .store
            .task_context(self.run_id, &scope)?
            .ok_or("模型连接、工作目录已变化或累计目标超过 48 KiB，请新建任务")?;
        Ok(TurnContext {
            agent_id: agent.id,
            model: &agent.settings.model,
            allocation: Default::default(),
            groups: Default::default(),
            handoff_start: None,
            image_bound: false,
            controller_model: None,
            scoped_history: false,
            coordinated: false,
            auto_reads: 0,
            metrics: Default::default(),
            compactions: 0,
            cause: None,
            task_goal: task.goal,
            checks: Vec::new(),
            acceptance: task.acceptance,
            task_round: task.round,
            execution_rules: instructions.clone(),
            instructions,
            preferences: &agent.settings.preferences,
            offset: 0,
            prior_messages: 0,
            tools,
        })
    }

    /// 仅修改本次模型请求的用户消息，不提升用户文本权限、不重复写入公开历史或断点。
    fn include_task(
        &self,
        context: &TurnContext<'_>,
        messages: &mut std::borrow::Cow<'_, [serde_json::Value]>,
    ) {
        if context.task_round == 1 && context.acceptance.is_none() {
            return;
        }
        let Some(pos) = messages
            .iter()
            .rposition(|m| m["role"] == "user" && m.get("dogo_steer").is_none())
        else {
            return;
        };
        let mut text = if context.task_round > 1 {
            format!(
                "继续同一主任务（第 {} 轮）。以下为用户目标和历次补充，后续要求优先。已完成的操作不要重复执行。\n{}",
                context.task_round, context.task_goal
            )
        } else {
            context.task_goal.clone()
        };
        if let Some(acceptance) = &context.acceptance {
            text.push_str(&format!(
                "\n主任务验收条件：{acceptance}\n交付时区分已验证、未验证和失败，并说明依据。"
            ));
        }
        messages.to_mut()[pos]["content"] = text.into();
    }

    /// worker.rs 从这里进入。返回更新后的对话，交给 worker 保存。
    pub(crate) async fn run_conversation(
        &self,
        agent: &Agent,
        mut conversation: Conversation,
        user_input: &str,
    ) -> Result<Conversation> {
        // 第 1 步：根据本轮助手和会话所属项目创建上下文。
        let mut context = self.prepare(agent, conversation.project.as_ref())?;
        // 第 2 步：run_turn 把本轮新增的消息写进 conversation.history。
        self.run_turn(&mut context, &mut conversation.history, user_input)
            .await?;
        Ok(conversation)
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
        context.scoped_history = history.messages().iter().any(|item| {
            matches!(
                item["type"].as_str(),
                Some("function_call" | "function_call_output" | "reasoning")
            )
        });
        let restored = crate::session::restore_messages(self.store.restore_exchange(self.run_id)?);
        context.prior_messages = context.offset + restored.len();
        // 新任务追加用户原话。恢复任务已有本轮记录，直接接上，避免重复追加同一个问题。
        if restored.is_empty() {
            if !self.images.is_empty() {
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
        // 下一站是 runtime/turn/step/mod.rs。它创建 Session，再调用 dogo_agent::run_with_events。
        step::run(self, context, history, input).await
    }
}

impl super::RunService {
    /// 未完成的请求只接收服务端明确给出的用量。调用者仍需按原始结果处理错误。
    /// 没有执行步骤的分支总结与对比仅计入当月，不改变主任务的资源目标。
    pub(crate) fn measure_response(
        &self,
        step: Option<i64>,
        response: &Result<Completion>,
        bytes: usize,
    ) -> rusqlite::Result<bool> {
        let Some(reply) = response.as_ref().ok().or_else(|| {
            response
                .as_ref()
                .err()
                .and_then(dogo_ai::ResponseFailure::completion)
        }) else {
            return Ok(false);
        };
        self.measure(step, reply, bytes)?;
        Ok(true)
    }

    fn measure(&self, step: Option<i64>, reply: &Completion, bytes: usize) -> rusqlite::Result<()> {
        let (provider, data) = self.usage_meter(reply, bytes);
        match step {
            Some(step) => self.store.add_usage(step, provider, &reply.model, &data),
            None => self
                .store
                .add_auxiliary_usage(provider, &reply.model, &data),
        }
    }

    fn usage_meter<'a>(&self, reply: &'a Completion, bytes: usize) -> (&'a str, serde_json::Value) {
        let provider = reply
            .model
            .strip_prefix("gateway/")
            .and_then(|r| r.split_once('/'))
            .map(|p| p.0)
            .unwrap_or_default();
        let prices = self
            .model
            .catalog
            .read()
            .unwrap()
            .managed
            .get(provider)
            .map(|p| Pricing {
                input: p.input_price,
                output: p.output_price,
            });
        (provider, reply.meter(bytes, prices))
    }
}
