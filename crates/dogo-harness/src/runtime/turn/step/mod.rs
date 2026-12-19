//! 第 6 站：这里把 DogO 的 Session 交给 dogo_agent::run_with_events。真正的循环在 dogo-agent/src/runtime.rs。
//! 读到循环里的 runtime.prepare、runtime.execute 等调用时，回到本文件找对应的实现。
//! 业务控制动作暂在这里路由，沿用既有 Session 状态与配对流程，本阶段不另建分发层。
mod inference;
pub(crate) mod policy;
mod progress;
mod prompt;
mod tools;

use super::{TurnContext, TurnRunner};
use crate::{
    events::{HarnessEvents, RunActor},
    features::collaboration::actions,
    llm::ModelRequest,
    tools::ToolSnapshot,
};
use dogo_agent::{
    Checkpoint, Decision, EventSink, Finish, MessageHistory, Prepared, Runtime, ToolCall,
    ToolOutput,
};
use dogo_ai::{Completion, Error, IncompleteReply, Message, TextSink};
use policy::{Action, StepPolicy};
pub(crate) use progress::StepProgress;

pub(crate) type StepResult<T = Decision> = dogo_agent::Result<T>;

// ************************************************************************
// 一、哪些数据跟着整轮对话走，哪些只用一步？
// ************************************************************************
/// 每次进入 run 都创建一个 Session。它记住用户原话、当前进度和已经要求修改回答的次数。
pub(crate) struct Session<'r, 'c, 'v> {
    pub(crate) runner: &'r TurnRunner<'r>,
    pub(crate) context: &'c mut TurnContext<'v>,
    input: &'c str,
    progress: StepProgress,
    pub(crate) revisions: usize,
}

/// 每次请求模型前生成一份 StepState，供程序处理这次回复时使用。模型看不到它。
pub(crate) struct StepState {
    /// 记住请求模型时开放的工具，等模型回复后用同一份清单检查调用。
    pub(crate) snapshot: ToolSnapshot,
    pub(crate) policy: StepPolicy,
    /// 本次模型请求在数据库里的步骤编号，记录用量和更新状态时用它定位。
    model_step: i64,
    size: usize,
}

// ************************************************************************
// 二、启动通用循环。读到 dogo_agent::run_with_events 时可以跳到 runtime.rs
// ************************************************************************
/// 委派给其他助手时，子任务也可能调用这里。用 BoxFuture 让递归的异步调用有固定大小，
/// 父任务仍然可以等待子任务完成，或在中途取消它。
pub(super) fn run<'a>(
    runner: &'a TurnRunner<'_>,
    context: &'a mut TurnContext<'_>,
    history: &'a mut MessageHistory,
    input: &'a str,
) -> futures_util::future::BoxFuture<'a, StepResult<String>> {
    Box::pin(async move {
        let events = HarnessEvents {
            partial: context
                .conversation_id
                .map(|_| runner.partial as &dyn TextSink),
            observer: runner.observation.observer(),
            actor: Some(RunActor::new(
                context.agent_id,
                context.conversation_id.is_none(),
                context
                    .tools
                    .temporary
                    .as_ref()
                    .map(|role| role.role.clone()),
            )),
        };
        let mut session = Session {
            runner,
            context,
            input,
            progress: StepProgress::default(),
            revisions: 0,
        };
        // 传入的 session 就是通用循环里名为 runtime 的参数。下面这些方法会由循环按需调用。
        dogo_agent::run_with_events(&mut session, history, &events).await
    })
}

// ************************************************************************
// 三、实现 Runtime。以一次“查询单价，再回答”为例
// ************************************************************************
// 下面的 ModelRequest 负责调用模型，StepState 留在程序里处理回复。
impl<'r> Runtime for Session<'r, '_, '_> {
    type Model = ModelRequest<'r>;
    type State = StepState;

    fn before_step(&mut self, history: &mut MessageHistory) -> StepResult<()> {
        if self.context.conversation_id.is_some() {
            let before = history.messages().len();
            self.context.tools.superseded =
                self.runner.steering.apply(history, self.context.offset);
            if history.messages().len() != before {
                self.runner.commentary.lock().unwrap().clear();
            }
            // 前一步公开的正文保留到工具和审批结束，期间点停止仍能拿到这段文字。
            self.runner.partial.lock().unwrap().clear();
        }
        Ok(())
    }

    /// 每一步都重新准备输入。第一次带上用户问题，查完单价后下一次还能带上工具结果。
    async fn prepare<'a>(
        &'a mut self,
        _: usize,
        history: &'a MessageHistory,
    ) -> StepResult<Prepared<'a, Self::Model, StepState>> {
        self.runner
            .prepare_inference(self.context, history, self.input, &mut self.progress)
            .await
    }

    /// 用量和授权复核必须成功，即使后续发现模型回复格式有误也要记账。
    fn record_completion(&mut self, state: &StepState, reply: &Completion) -> StepResult<()> {
        self.runner
            .record_usage(state.model_step, reply, state.size)?;
        self.context.tools.check_temporary()?;
        Ok(())
    }

    fn finish_inference(&mut self, state: &StepState, error: Option<&Error>) -> StepResult<()> {
        let reason = error
            .filter(|e| e.is::<IncompleteReply>())
            .map(|e| e.to_string());
        self.runner.store.update_step(
            state.model_step,
            if error.is_none() {
                "completed"
            } else {
                "failed"
            },
            reason.as_deref(),
        )?;
        Ok(())
    }

    /// 普通会话在执行工具前、继续循环前都保存恢复点。协作流程由工作流另行保存。
    fn checkpoint(&mut self, _: Checkpoint, history: &MessageHistory) -> StepResult<()> {
        if self.context.conversation_id.is_some() && !self.context.staged {
            self.runner.store.checkpoint(
                self.runner.run_id,
                &history.messages()[self.context.offset..],
            )?;
        }
        Ok(())
    }

    // ************************************************************************
    // 四、模型回复后，决定下一步做什么
    // ************************************************************************
    /// 先看模型想做什么。普通回答和工具交给通用循环，协作、审查等特殊请求在这里处理。
    async fn decide(
        &mut self,
        state: &StepState,
        history: &MessageHistory,
        output: &[Message],
        calls: &[ToolCall],
    ) -> StepResult {
        // 本次推理没有看到刚到的指令，丢弃旧答复和整批未执行调用。用量和步数仍照实计入。
        if self.context.conversation_id.is_some()
            && !self.runner.steering.accept_reply(calls.is_empty())
        {
            return Ok(Decision::Retry);
        }
        let action = state.policy.classify(calls)?;
        // 仅采纳通过引导和阶段校验的公开正文。工具参数、推理内容和子助手交接不进入进度。
        if self.context.conversation_id.is_some()
            && matches!(action, Action::Tools | Action::Plan)
            && let Some(text) = output.iter().rev().find_map(dogo_ai::assistant_text)
            && !text.trim().is_empty()
        {
            *self.runner.commentary.lock().unwrap() = text.trim().to_owned();
        }
        let runner = self.runner;
        let context = &mut *self.context;
        let progress = &mut self.progress;
        match action {
            // 返回 Proceed 后，通用循环看 calls 是否为空，再选择保存正文或调用下面的 execute。
            Action::Answer | Action::Tools => Ok(Decision::Proceed),
            Action::RejectSummary => runner.retry_summary(context, progress, calls),
            Action::Review(review) => runner.review_result(context, review, output, calls),
            Action::Submit(call) => actions::submit(call),
            Action::Block(call) => actions::block_merge(call),
            Action::Recall(call) => runner.recall_history(context, history, call),
            Action::Ask(node, call) => runner.ask_coordinator(context, node, call).await,
            Action::Plan => {
                runner
                    .execute_generated_plan(context, history, self.input, progress, state, calls)
                    .await
            }
        }
    }

    /// 执行这批工具，例如查询单价。结果交回通用循环，由 Pending::commit 按调用 ID 写入历史。
    async fn execute(
        &mut self,
        state: &StepState,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        self.runner
            .execute_tools(
                self.context,
                &mut self.progress,
                &state.snapshot,
                calls,
                events,
            )
            .await
    }

    /// 只有模型空答或回复被截断时才会走这里。返回提示文字就再试一步，返回 None 就结束并报错。
    fn recover(&mut self, _: &StepState, reason: &IncompleteReply) -> Option<String> {
        self.recover_local(reason)
    }

    /// 已有文字回答时检查是否可以交付。接受就结束循环，需要修改就带着反馈继续。
    fn finish(&mut self, _: &StepState, answer: String) -> StepResult<Finish> {
        self.check_delivery(answer)
    }
}
