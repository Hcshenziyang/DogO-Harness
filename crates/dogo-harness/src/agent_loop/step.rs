//! DogO 与单助手循环的边界。每个会话或子任务拥有自己的 Session。
//! 通用循环处理推理和消息配对，这里负责准入、审计、授权复核、协作和交付。
mod actions;
mod completion;
mod inference;
mod policy;
mod progress;
mod prompt;
mod review;
mod tools;

use super::{TurnContext, TurnRunner};
use crate::{llm::ModelRequest, tools::ToolSnapshot};
use dogo_agent::{
    Decision, Event, Finish, MessageHistory, Prepared, Runtime, ToolCall, ToolOutput,
};
use dogo_ai::{IncompleteReply, Message};
use policy::{Action, StepPolicy};
use progress::StepProgress;
use std::sync::atomic::Ordering;

type StepResult<T = Decision> = dogo_agent::Result<T>;

struct Session<'r, 'c, 'v> {
    runner: &'r TurnRunner<'r>,
    context: &'c mut TurnContext<'v>,
    input: &'c str,
    progress: StepProgress,
    revisions: usize,
}

/// 只对本次响应有效。工具执行必须复用推理前的授权快照。
struct StepState {
    snapshot: ToolSnapshot,
    policy: StepPolicy,
    model_step: i64,
    size: usize,
}

// 委派会递归进入同一个循环。在回合边界擦除 Future 类型，仍由父任务直接等待和取消。
pub(super) fn run<'a>(
    runner: &'a TurnRunner<'_>,
    context: &'a mut TurnContext<'_>,
    history: &'a mut MessageHistory,
    input: &'a str,
) -> futures_util::future::BoxFuture<'a, StepResult<String>> {
    Box::pin(async move {
        let mut session = Session {
            runner,
            context,
            input,
            progress: StepProgress::default(),
            revisions: 0,
        };
        // 此上限只负责保证循环有界。共享额度仍须在每步推理前原子扣减。
        let limit = runner.remaining_steps.load(Ordering::Relaxed);
        dogo_agent::run(&mut session, history, limit).await
    })
}

impl<'r> Runtime for Session<'r, '_, '_> {
    type Model = ModelRequest<'r>;
    type State = StepState;

    fn before_step(&mut self, history: &mut MessageHistory) -> StepResult<()> {
        if self.context.conversation_id.is_some() {
            let last = self.runner.remaining_steps.load(Ordering::Relaxed) <= 1;
            self.context.tools.superseded =
                self.runner
                    .steering
                    .apply(history, self.context.offset, last);
            // 前一步公开的正文保留到工具和审批结束，期间点停止仍能拿到这段文字。
            self.runner.partial.lock().unwrap().clear();
        }
        Ok(())
    }

    async fn prepare<'a>(
        &'a mut self,
        number: usize,
        history: &'a MessageHistory,
    ) -> StepResult<Prepared<'a, Self::Model, StepState>> {
        self.runner
            .prepare_inference(
                self.context,
                history,
                self.input,
                &mut self.progress,
                number,
            )
            .await
    }

    fn event(&mut self, state: &StepState, event: Event<'_>) -> StepResult<()> {
        let runner = self.runner;
        match event {
            Event::Completion(reply) => {
                runner.meter(state.model_step, self.context.agent_id, reply, state.size)?;
                self.context.tools.check_temporary()?;
            }
            Event::InferenceFinished(error) => {
                let reason = error
                    .filter(|e| e.is::<IncompleteReply>())
                    .map(|e| e.to_string());
                runner.store.update_step(
                    state.model_step,
                    if error.is_none() {
                        "completed"
                    } else {
                        "failed"
                    },
                    reason.as_deref(),
                )?;
            }
            Event::BeforeTools(history, _) | Event::Continue(history) => {
                if self.context.conversation_id.is_some() && !self.context.staged {
                    runner
                        .store
                        .checkpoint(runner.run_id, &history.messages()[self.context.offset..])?;
                }
            }
        }
        Ok(())
    }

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
        let runner = self.runner;
        let context = &mut *self.context;
        let progress = &mut self.progress;
        match action {
            Action::Answer | Action::Tools => Ok(Decision::Proceed),
            Action::RejectSummary => runner.retry_summary(context, progress, calls),
            Action::Evidence(call) => {
                runner.record_evidence(context, progress, call, state.policy.budget)
            }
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

    async fn execute(
        &mut self,
        state: &StepState,
        calls: &[ToolCall],
    ) -> StepResult<Vec<ToolOutput>> {
        self.runner
            .execute_tools(self.context, &mut self.progress, &state.snapshot, calls)
            .await
    }

    fn recover(&mut self, state: &StepState, reason: &IncompleteReply) -> Option<String> {
        self.recover_local(&state.policy, reason)
    }

    fn finish(&mut self, state: &StepState, answer: String) -> StepResult<Finish> {
        self.check_delivery(state.policy.budget, answer)
    }
}
