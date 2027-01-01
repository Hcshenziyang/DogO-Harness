//! 第 6 站：这里把 DogO 的 Session 交给 dogo_agent::run_with_events。真正的循环在 dogo-agent/src/runtime.rs。
//! 读到循环里的 runtime.prepare、runtime.execute 等调用时，回到本文件找对应的实现。
//! 每批工具执行后检查唤醒条件。只有需要决策时才调用调度模型。

mod inference;
pub(crate) mod progress;
mod prompt;
mod tools;

use super::supervisor::{Evidence, Supervisor};
use super::{TurnContext, TurnRunner};
use crate::events::step_log::StepLog;
use crate::{
    events::{HarnessEvents, RunActor},
    llm::ModelRequest,
    tools::ToolSnapshot,
};
use dogo_agent::{
    Checkpoint, Decision, EventSink, MessageHistory, Prepared, Runtime, ToolCall, ToolOutput,
};
use dogo_ai::{Completion, Error, IncompleteReply, Message, TextSink};
use progress::StepProgress;

pub type StepResult<T = Decision> = dogo_agent::Result<T>;

// ************************************************************************
// 一、哪些数据跟着整轮对话走，哪些只用一步？
// ************************************************************************
/// 每次进入 run 都创建一个 Session。它记住用户原话、当前进度和已经要求修改回答的次数。
pub(crate) struct Session<'r, 'c, 'v> {
    pub(crate) runner: &'r TurnRunner<'r>,
    pub(crate) context: &'c mut TurnContext<'v>,
    input: &'c str,
    progress: StepProgress,
    generation: usize,
    plan: crate::context::Plan,
    supervisor: Option<&'c mut Supervisor>,
    rejected_tokens: Option<usize>,
    unavailable: Option<String>,
    draft: Option<(inference::Draft, ModelRequest<'r>)>,
    // 仅执行者在当前会话内暂存校验所需的回执，调度状态与断点不包含这些原文。
    evidence: Vec<Evidence>,
    traced: usize,
    corrected_recall: bool,
}

/// 每次请求模型前生成一份 StepState，供程序处理这次回复时使用。模型看不到它。
pub(crate) struct StepState {
    /// 记住请求模型时开放的工具，等模型回复后用同一份清单检查调用。
    pub(crate) snapshot: ToolSnapshot,
    recall: bool,
    report: bool,
    /// 本次模型请求在数据库里的步骤编号，记录用量和更新状态时用它定位。
    model_step: i64,
    size: usize,
    /// 用于下一步校准。临时桌面截图只在本次实际发送时追加，不作为后续文本的基线。
    budget_bytes: Option<usize>,
}

// ************************************************************************
// 二、启动通用循环。读到 dogo_agent::run_with_events 时可以跳到 runtime.rs
// ************************************************************************
/// 收到补充时将控制权交回调度 Agent，不能让执行 Agent 消费新指令或提交答复。
#[derive(Debug)]
pub(super) struct Revised;
impl std::fmt::Display for Revised {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("任务要求已变化，请重新调度")
    }
}
impl std::error::Error for Revised {}

/// 不持有执行模型名额等待用户改口。已经发出的工具独立收尾，不能丢掉其回执。
pub(crate) struct ExecutionRequest<'a> {
    request: ModelRequest<'a>,
    revised: Option<tokio_util::sync::CancellationToken>,
}
impl dogo_ai::Model for ExecutionRequest<'_> {
    async fn complete(&self, input: dogo_ai::ModelInput<'_>) -> StepResult<Completion> {
        match &self.revised {
            None => self.request.complete(input).await,
            Some(token) => tokio::select! {
                biased;
                _=token.cancelled()=>Err(Revised.into()),
                result=self.request.complete(input)=>result
            },
        }
    }
}

pub(super) async fn run(
    runner: &TurnRunner<'_>,
    context: &mut TurnContext<'_>,
    history: &mut MessageHistory,
    input: &str,
) -> StepResult<String> {
    match Supervisor::load(runner, context, history)? {
        Some(mut controller) => controller.coordinate(runner, context, history, input).await,
        None => {
            runner.steering.direct();
            execute_assignment(runner, context, history, input, None).await
        }
    }
}

/// 调度与执行各自管理上下文。旧的显式关闭调度和 CLI 路径仍直接执行。
pub(super) fn execute_assignment<'a>(
    runner: &'a TurnRunner<'_>,
    context: &'a mut TurnContext<'_>,
    history: &'a mut MessageHistory,
    input: &'a str,
    supervisor: Option<&'a mut Supervisor>,
) -> futures_util::future::BoxFuture<'a, StepResult<String>> {
    Box::pin(async move {
        let events = HarnessEvents {
            partial: supervisor
                .is_none()
                .then_some(runner.partial as &dyn TextSink),
            observer: runner.observation.observer(),
            actor: Some(RunActor::new(context.agent_id)),
        };
        context.checks.clear();
        let mut session = Session {
            plan: crate::context::Plan::new(runner.compression.map(|create| create())),
            runner,
            context,
            input,
            progress: StepProgress::default(),
            generation: supervisor.as_deref().map_or(0, Supervisor::generation),
            supervisor,
            rejected_tokens: None,
            unavailable: None,
            draft: None,
            evidence: Vec::new(),
            traced: history.messages().len(),
            corrected_recall: false,
        };
        dogo_agent::run_with_events(&mut session, history, &events).await
    })
}

// ************************************************************************
// 三、实现 Runtime。以一次“查询单价，再回答”为例
// ************************************************************************
// 下面的 ModelRequest 负责调用模型，StepState 留在程序里处理回复。
impl<'r> Runtime for Session<'r, '_, '_> {
    type Model = ExecutionRequest<'r>;
    type State = StepState;

    async fn before_step(&mut self, history: &mut MessageHistory) -> StepResult<()> {
        let mut first = true;
        loop {
            let before = history.messages().len();
            self.context.exchange_len = before.saturating_sub(self.context.offset);
            if let Some(ctrl) = self.supervisor.as_deref_mut() {
                ctrl.receive_controls(self.runner, self.context).await?;
                if !self.runner.steering.accept_reply(false) {
                    return Err(Revised.into());
                }
            } else {
                self.context.tools.superseded =
                    self.runner.steering.apply(history, self.context.offset);
            }
            let generation = self.supervisor.as_deref().map_or(0, Supervisor::generation);
            if history.messages().len() != before || self.generation != generation {
                if self.generation != generation {
                    self.plan.reset();
                }
                self.generation = generation;
                self.runner.commentary.lock().unwrap().clear();
                self.evidence.clear();
                self.context.checks.clear();
                self.progress = StepProgress::default();
            } else if let Some(cause) = self.progress.guard(self.supervisor.is_some()) {
                if let Some(ctrl) = &self.supervisor {
                    ctrl.guard(self.runner, cause, "pause", self.progress.repeated())?;
                }
                let step = self.runner.store.begin_step(
                    self.runner.run_id,
                    self.context.agent_id,
                    crate::store::StepKind::Control,
                    "loop_pause",
                    None,
                    Some("连续多批未取得进展，已暂停并保留断点"),
                )?;
                self.runner.store.update_step(step, "completed", None)?;
                return Err(super::Paused.into());
            }
            // 前一步公开的正文保留到工具和审批结束，期间点停止仍能拿到这段文字。
            self.runner.partial.lock().unwrap().clear();
            let len = history.messages().len();
            let draft = self.preflight(history, first).await?;
            let generation = self.supervisor.as_deref().map_or(0, Supervisor::generation);
            if history.messages().len() != len || self.generation != generation {
                self.generation = generation;
                self.runner.commentary.lock().unwrap().clear();
                self.evidence.clear();
                self.progress = StepProgress::default();
            }
            self.runner.check_pause()?;
            let request = self
                .runner
                .model_slot(self.context.execution_model())
                .await?;
            // 排队期间用户可能已经补充要求。旧请求尚未发出，先释放名额再重新调度和组装。
            if !self.runner.steering.accept_reply(false) {
                first = false;
                continue;
            }
            if self.supervisor.is_some() {
                // 等待名额期间可能隐藏或移除了此前可用的执行模型。
                if let Err(error) = super::resources::validate_selection(
                    self.runner,
                    self.context,
                    Some(self.context.execution_model()),
                    None,
                ) {
                    if self.rejected_tokens.is_some()
                        || self.unavailable.is_some()
                        || !super::resources::can_reassign(self.runner, self.context)
                    {
                        return Err(error);
                    }
                    self.unavailable = Some(error.to_string());
                    first = true;
                    continue;
                }
            }
            self.draft = Some((draft, request));
            return Ok(());
        }
    }

    /// 每一步都重新准备输入。第一次带上用户问题，查完单价后下一次还能带上工具结果。
    async fn prepare<'a>(
        &'a mut self,
        _: usize,
        _: &'a MessageHistory,
    ) -> StepResult<Prepared<'a, Self::Model, StepState>> {
        let (draft, request) = self.draft.take().ok_or("未完成推理前检查")?;
        self.plan.commit(self.context.metrics.tokens);
        self.runner.prepare_inference(self.context, draft, request)
    }

    /// 用量和授权复核必须成功，即使后续发现模型回复格式有误也要记账。
    fn record_completion(&mut self, state: &StepState, reply: &Completion) -> StepResult<()> {
        self.rejected_tokens = None;
        self.unavailable = None;
        self.runner
            .record_usage(state.model_step, reply, state.size)?;
        self.plan.observe(reply, state.budget_bytes);
        Ok(())
    }

    fn retry_rejected(&mut self, _: &StepState, error: &Error) -> bool {
        // 每次执行推理只允许一次资源调整后重发，两种错误不能相互触发重试。
        if self.rejected_tokens.is_some() || self.unavailable.is_some() {
            return false;
        }
        if crate::context::is_context_error(error) {
            self.rejected_tokens = Some(self.context.metrics.tokens);
            return true;
        }
        if self.supervisor.is_some()
            && let Some(failure) = error.downcast_ref::<crate::llm::transport::Failure>()
            && failure.retryable
            && !failure.partial
            && failure.retries > 0
            && super::resources::can_reassign(self.runner, self.context)
        {
            self.unavailable = Some(failure.to_string());
            return true;
        }
        false
    }

    fn finish_inference(&mut self, state: &StepState, error: Option<&Error>) -> StepResult<()> {
        if let Some(usage) = error.and_then(dogo_ai::ResponseFailure::completion) {
            self.runner
                .record_usage(state.model_step, usage, state.size)?;
        }
        let reason = error
            .filter(|e| {
                e.is::<IncompleteReply>()
                    || e.is::<crate::llm::transport::Failure>()
                    || e.is::<dogo_ai::ResponseFailure>()
            })
            .map(|e| e.to_string());
        self.runner.store.update_step(
            state.model_step,
            if error.is_none() {
                "completed"
            } else if error.is_some_and(|e| e.is::<Revised>()) {
                "interrupted"
            } else {
                "failed"
            },
            reason.as_deref(),
        )?;
        Ok(())
    }

    /// 执行工具前、继续循环前都保存恢复点。
    fn checkpoint(&mut self, stage: Checkpoint, history: &MessageHistory) -> StepResult<()> {
        self.runner.store.checkpoint(
            self.runner.run_id,
            &history.messages()[self.context.offset..],
        )?;
        if let Some(ctrl) = self.supervisor.as_deref()
            && self.traced < history.messages().len()
        {
            self.runner.store.record_agent_trace(
                self.runner.run_id,
                &ctrl.lane(),
                &history.messages()[self.traced..],
            )?;
            self.traced = history.messages().len();
        }
        if stage == Checkpoint::AfterStep
            && let Some(ctrl) = &self.supervisor
        {
            ctrl.checkpoint(self.runner)?;
        }
        Ok(())
    }

    // ************************************************************************
    // 四、模型回复后，决定下一步做什么
    // ************************************************************************
    /// 先看模型想做什么。普通回答和工具交给通用循环，汇报和复查请求在这里处理。
    async fn decide(
        &mut self,
        state: &StepState,
        history: &MessageHistory,
        output: &[Message],
        calls: &[ToolCall],
    ) -> StepResult {
        // 推理等待期间用户也能暂停。先停在上一个安全断点，避免本次候选直接交付或启动工具。
        self.runner.check_pause()?;
        if !self.runner.steering.accept_reply(false) {
            return Ok(Decision::Retry);
        }
        if let Some(ctrl) = &mut self.supervisor {
            self.context.exchange_len =
                history.messages().len().saturating_sub(self.context.offset);
            ctrl.consumed(&mut self.evidence);
            if ctrl.receive_controls(self.runner, self.context).await? {
                return Ok(Decision::Retry);
            }
            if calls.is_empty()
                && ctrl.check_finish()
                && ctrl
                    .check_delivery(self.runner, self.context, history, &self.evidence)
                    .await?
            {
                self.runner.partial.lock().unwrap().clear();
                return Ok(Decision::Retry);
            }
            if calls.iter().any(|c| c.name == "supervisor_report") {
                if !state.report {
                    return Err("本步未开放调度汇报".into());
                }
                return Ok(Decision::Results(ctrl.voluntary(
                    self.runner,
                    self.context,
                    history,
                    calls,
                )?));
            }
        }
        // 审核完成才封口，等待期间到达的用户指令优先。
        if !self
            .runner
            .steering
            .accept_reply(calls.is_empty() && self.supervisor.is_none())
        {
            return Ok(Decision::Retry);
        }
        if let [call] = calls
            && state.recall
            && call.name == "recall_history"
        {
            let args: serde_json::Value = serde_json::from_str(&call.arguments)?;
            let found = super::supervisor::recall_record(
                self.supervisor.as_deref(),
                self.context,
                history,
                &args,
            )
            .await?;
            let decision = self
                .runner
                .recall_history(self.context, call, &args, found)?;
            if let Decision::Results(results) = &decision
                && let Some(result) = results.first()
            {
                self.progress.recall(call, result);
                if let Some(ctrl) = &mut self.supervisor {
                    ctrl.recall(result.status);
                    self.runner
                        .steering
                        .completed_batches(ctrl.completed_batches());
                }
            }
            return Ok(decision);
        }
        // 未装配流程时，伪造的控制调用也不能与有副作用的普通工具混发。
        if calls
            .iter()
            .any(|call| crate::tools::is_control_call(&call.name))
        {
            // 同一分工只允许纠正一次错误的历史回读请求。整批拒绝，不解析编号，
            // 不返回任何历史，也不执行同批的文件、命令或其他动作。
            if self.supervisor.is_some()
                && !self.corrected_recall
                && calls.iter().any(|c| c.name == "recall_history")
            {
                self.corrected_recall = true;
                return Ok(Decision::Results(calls.iter().map(|c|ToolOutput::not_executed(
                    c, "本批均未执行。只能单独调用本步已声明的 recall_history，不能与其他工具混用。已有充分证据时直接报告结果。"
                )).collect()));
            }
            return Err("控制调用未授权，本批操作未执行".into());
        }
        if !calls.is_empty() && self.supervisor.is_none() {
            self.runner.record_commentary(state.model_step, output)?;
        }
        Ok(Decision::Proceed)
    }

    /// 执行这批工具，例如查询单价。结果交回通用循环，由 Pending::commit 按调用 ID 写入历史。
    async fn execute(
        &mut self,
        state: &StepState,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        if let Some(ctrl) = &self.supervisor {
            ctrl.before_tools(self.runner, &state.snapshot, calls)?;
        }
        let waiting = || {
            self.runner
                .approvals
                .as_ref()
                .map(|gate| gate.waited())
                .unwrap_or_default()
        };
        let start_wait = waiting();
        let result = self
            .runner
            .execute_batch(
                self.context,
                &mut self.progress,
                &state.snapshot,
                calls,
                events,
            )
            .await?;
        if let Some(ctrl) = &mut self.supervisor {
            ctrl.exclude_wait(waiting().saturating_sub(start_wait));
            ctrl.collect(calls, &result, &state.snapshot, &mut self.evidence);
            Evidence::record_checks(
                &mut self.context.checks,
                ctrl.completed_batches(),
                calls,
                &result,
                &self.context.task_goal,
            );
            self.runner
                .steering
                .completed_batches(ctrl.completed_batches());
        }
        Ok(result.into_iter().map(|r| r.output).collect())
    }
}

impl TurnRunner<'_> {
    /// 仅采纳用户引导检查通过后的公开正文，内部复核不进入会话进度。
    fn record_commentary(&self, step: i64, output: &[Message]) -> StepResult<()> {
        if let Some(text) = output.iter().rev().find_map(dogo_ai::assistant_text)
            && !text.trim().is_empty()
        {
            self.store.public_note(step, text.trim())?;
            *self.commentary.lock().unwrap() = text.trim().to_owned();
        }
        Ok(())
    }
}
