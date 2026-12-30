//! 想看一次对话怎么跑，先读第三部分的 run。它负责安排顺序，Runtime 提供每一步的具体做法。
//! 例如问“3 本笔记本多少钱？”时，模型可以先请求查单价，再请求算总价，最后给出回答。
use crate::{
    Error, Event, EventSink, FinishReason, MessageHistory, Result, ToolCall, ToolOutput,
    event::{Lifecycle, TextEvents},
};
use dogo_ai::{Completion, IncompleteReply, Message, Model, ModelInput, TextSink, assistant_text};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashSet, future::Future};

// ************************************************************************
// 一、请求模型和调用工具时，要传哪些数据？
// ************************************************************************
/// 每次请求模型之前，prepare都会打包返回
pub struct Prepared<'a, M, S> {
    pub model: M,
    pub input: ModelInput<'a>,
    /// state：本次允许使用哪些工具、权限检查结果等，存储，便于后续权限校验
    pub state: S,
}
/// 只有准备执行工具或继续下一步时才写检查点。最终答复由宿主统一提交。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checkpoint {
    BeforeTools,
    AfterStep,
}

// ************************************************************************
// 二、Runtime 接口。模型回复后，程序可以做哪些决定？
// ************************************************************************
pub enum Decision {
    /// 按模型的回复处理。有工具请求就执行工具，没有就取出回答。
    Proceed,
    /// 程序已经处理了这批请求，直接把结果写入历史，避免重复执行。
    Results(Vec<ToolOutput>),
    /// 用程序指定的文字作为回答，只把这段文字写入历史，随后交给finish检查。
    Answer(String),
    /// 跳过这次回复，不写入历史。下次 prepare 可以补充纠错提示。
    Retry,
}

/// 已经有了文字回答，finish决定是否可以交给用户。
pub enum Finish {
    /// 结束循环，返回这段文字。
    Accept(String),
    /// 保留原回答，把修改意见追加到历史里，让模型再答一次。
    Revise(String),
}

/// 谁实现 Runtime，谁就负责告诉 run 怎么准备输入、怎么执行工具。
/// 例如 agent.rs 里的 Agent 实现了 prepare 和 execute，其余方法直接用下面的默认行为。
pub trait Runtime: Send {
    type Model: Model + Send;
    type State: Send + Sync;

    /// 此时上一批工具已全部配对，宿主可以安全追加运行期间收到的输入。
    fn before_step(
        &mut self,
        _history: &mut MessageHistory,
    ) -> impl Future<Output = Result<()>> + Send {
        std::future::ready(Ok(()))
    }

    /// 根据当前步数和历史消息，重新准备模型、输入和本步要用的数据。
    /// number 从 1 开始。返回值可以借用 self 和 history，生命周期用 'a 表示。
    fn prepare<'a>(
        &'a mut self,
        number: usize,
        history: &'a MessageHistory,
    ) -> impl Future<Output = Result<Prepared<'a, Self::Model, Self::State>>> + Send;

    /// 在解析回复前记录必要用量。记账失败必须停止，不能作为模型空答重试。
    fn record_completion(&mut self, _state: &Self::State, _reply: &Completion) -> Result<()> {
        Ok(())
    }

    /// 关闭已发出的模型请求，包含连接、记账和格式检查失败的情况。
    fn finish_inference(&mut self, _state: &Self::State, _error: Option<&Error>) -> Result<()> {
        Ok(())
    }

    /// 仅在请求被拒绝且没有流式正文时允许宿主重新组装。此时推理名额已释放。
    fn retry_rejected(&mut self, _state: &Self::State, _error: &Error) -> bool {
        false
    }

    fn checkpoint(&mut self, _stage: Checkpoint, _history: &MessageHistory) -> Result<()> {
        Ok(())
    }

    /// 模型空答或回复被截断时，可以返回一句提示让模型再答一次。默认返回 None，停止循环。
    /// 工具执行失败不会走这里，避免把已经做过的操作再做一遍。
    fn recover(&mut self, _state: &Self::State, _reason: &IncompleteReply) -> Option<String> {
        None
    }

    /// 在执行工具或保存回答之前检查整批回复。默认放行，按 Proceed 处理。
    fn decide(
        &mut self,
        _state: &Self::State,
        _history: &MessageHistory,
        _output: &[Message],
        _calls: &[ToolCall],
    ) -> impl Future<Output = Result<Decision>> + Send {
        std::future::ready(Ok(Decision::Proceed))
    }

    /// 执行这批工具请求。结果顺序可以变化，但每个请求都要有一条 ID 相同的结果。
    /// 实际执行器在调用发生时上报工具事件，用 ToolOutput::resolve 转换单个结果。
    /// 直接返回 Err 会结束循环，不会自动重试。
    fn execute(
        &mut self,
        state: &Self::State,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> impl Future<Output = Result<Vec<ToolOutput>>> + Send;

    /// 默认接受回答。需要检查答案时，可以重写这个方法，让模型按反馈修改。
    fn finish(&mut self, _state: &Self::State, answer: String) -> Result<Finish> {
        Ok(Finish::Accept(answer))
    }
}

// ************************************************************************
// 三、Agent Loop 从这里开始。一次循环最多请求一次模型。
// ************************************************************************
/// 从已有的 history 继续，调用方应先放入用户消息。
pub async fn run<R: Runtime>(runtime: &mut R, history: &mut MessageHistory) -> Result<String> {
    run_with_events(runtime, history, &()).await
}

/// 观察一次运行。宿主取消时直接丢弃 Future，未配对的工具请求由 Pending 撤回。
pub async fn run_with_events<R: Runtime>(
    runtime: &mut R,
    history: &mut MessageHistory,
    events: &dyn EventSink,
) -> Result<String> {
    let mut lifecycle = Lifecycle::start(events);
    let result = run_loop(runtime, history, &mut lifecycle).await;
    lifecycle.reason = if result.is_ok() {
        FinishReason::Completed
    } else {
        FinishReason::Failed
    };
    result
}

async fn run_loop<R: Runtime>(
    runtime: &mut R,
    history: &mut MessageHistory,
    events: &mut Lifecycle<'_>,
) -> Result<String> {
    loop {
        let number = events.next_step();
        runtime.before_step(history).await?;
        // 第 1 步：模型请求结束即释放名额和对宿主的借用，避免占用到工具执行阶段。
        let (state, response, rejected) = {
            let Prepared {
                model,
                mut input,
                state,
            } = runtime.prepare(number, history).await?;
            events.start_inference();
            let text = TextEvents::new(events, input.partial);
            input.partial = Some(&text);
            let response = model.complete(input).await;
            let rejected = response.is_err() && !text.has_output();
            (state, response, rejected)
        };

        // 第 2 步：观察回复与写入用量分开。即使格式错误，模型请求也已发生。
        let parsed = match response {
            Ok(completion) => {
                events.emit(Event::Completion(&completion));
                if let Err(error) = runtime.record_completion(&state, &completion) {
                    events.finish_inference(Some(&error));
                    runtime.finish_inference(&state, Some(&error))?;
                    return Err(error);
                }
                parse(completion.items)
            }
            Err(error) => Err(error),
        };
        let error = parsed.as_ref().err();
        events.finish_inference(error);
        runtime.finish_inference(&state, error)?;

        // 第 3 步：只补救没有执行操作的请求。
        let reply = match parsed {
            Ok(reply) => reply,
            Err(error) => {
                if rejected && runtime.retry_rejected(&state, &error) {
                    continue;
                }
                if let Some(incomplete) = error.downcast_ref::<IncompleteReply>()
                    && let Some(feedback) = runtime.recover(&state, incomplete)
                {
                    history.add_user(&feedback);
                    runtime.checkpoint(Checkpoint::AfterStep, history)?;
                    continue;
                }
                return Err(error);
            }
        };
        // 第 4 步：让程序先看一遍回复，决定是否执行工具。此时还没把这次回复写入历史。
        let action = runtime
            .decide(&state, history, &reply.output, &reply.calls)
            .await?;
        let answer = match action {
            Decision::Proceed if reply.calls.is_empty() => {
                history.add_output(reply.output);
                reply.answer
            }
            Decision::Proceed => {
                let batch = history.pending(reply.output);
                runtime.checkpoint(Checkpoint::BeforeTools, batch.history)?;
                let results = runtime.execute(&state, &reply.calls, events).await?;
                batch.commit(&reply.calls, results)?;
                None
            }
            Decision::Results(results) => {
                if reply.calls.is_empty() {
                    return Err("没有对应调用的工具结果".into());
                }
                history
                    .pending(reply.output)
                    .commit(&reply.calls, results)?;
                None
            }
            Decision::Answer(text) => {
                history.add_output(vec![
                    json!({"type":"message","role":"assistant","content":text}),
                ]);
                Some(text)
            }
            Decision::Retry => None,
        };
        // 第 5 步：有回答就交给 finish。接受就返回，要求修改就追加反馈。
        // 刚执行完工具时 answer 是 None，跳过检查，下一步让模型读取工具结果。
        if let Some(text) = answer {
            match runtime.finish(&state, text)? {
                Finish::Accept(result) => return Ok(result),
                Finish::Revise(feedback) => history.add_user(&feedback),
            }
        }
        runtime.checkpoint(Checkpoint::AfterStep, history)?;
    }
}

// ************************************************************************
// 四、parse 怎么从模型回复里找出工具请求和回答？
// ************************************************************************
// output 保留原始消息，供写入历史。calls 供执行工具，answer 供检查最终回答。
struct Reply {
    output: Vec<Message>,
    calls: Vec<ToolCall>,
    answer: Option<String>,
}

/// 在记录轨迹、写入历史或调用工具前，核对回复身份并移除宿主保留的标记。
/// 只有宿主能写入用户指令和工具回执。允许无角色的推理项和工具调用。
/// 失败时应丢弃整批输出。工具参数、调用 ID 和权限仍由执行路径另行检查。
pub fn validate_model_output(output: &mut [Message]) -> Result<()> {
    for item in output {
        let has_role = item["type"] == "message" || !item["role"].is_null();
        if item["type"] == "function_call_output" || (has_role && item["role"] != "assistant") {
            return Err("模型返回了非助手身份的消息或工具回执".into());
        }
        // 顶层 dogo_ 标记由宿主维护。仅保留 Chat 适配器回放推理所需的两个字段，
        // 避免模型输出被当作用户补充、图片引用或已提交的交付稿。
        if let Some(fields) = item.as_object_mut() {
            fields.retain(|key, _| {
                !key.starts_with("dogo_") || matches!(key.as_str(), "dogo_model" | "dogo_reasoning")
            });
        }
    }
    Ok(())
}

// 在执行任何工具之前，先检查整批回复。
fn parse(mut output: Vec<Message>) -> Result<Reply> {
    if output.is_empty() {
        return Err(IncompleteReply::Empty.into());
    }
    validate_model_output(&mut output)?;
    // 只取出 function_call 消息，转换成程序能使用的 ToolCall。
    let calls = output
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(ToolCall::deserialize)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // 每个请求都要有调用 ID 和工具名，同一批里的 ID 不能重复。
    // 模型如果提供了状态，就必须是 completed，表示这条请求已生成完整。
    let mut ids = HashSet::new();
    for call in &calls {
        if call.call_id.trim().is_empty()
            || call.name.trim().is_empty()
            || !ids.insert(&call.call_id)
            || call
                .status
                .as_deref()
                .is_some_and(|status| status != "completed")
        {
            return Err("模型返回了无效的工具调用".into());
        }
    }
    // 没有工具请求时，从后往前找最后一条助手正文。
    // 只要还有工具要调用，就先等工具结果，即使同时有文字也不作为最终回答。
    let answer = if calls.is_empty() {
        Some(
            output
                .iter()
                .rev()
                .find_map(assistant_text)
                .ok_or("模型没有返回正文或工具调用")?,
        )
    } else {
        None
    };
    Ok(Reply {
        output,
        calls,
        answer,
    })
}
