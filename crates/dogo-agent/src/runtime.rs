//! 想看一次对话怎么跑，先读第三部分的 run。它负责安排顺序，Runtime 提供每一步的具体做法。
//! 例如问“3 本笔记本多少钱？”时，模型可以先请求查单价，再请求算总价，最后给出回答。
use crate::{Error, MessageHistory, Result, ToolCall};
use dogo_ai::{Completion, IncompleteReply, Message, Model, ModelInput, assistant_text};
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
/// 一次工具调用的结果。同一个工具可以调用多次，靠call_id区分每一次调用。
#[derive(Debug)]
pub struct ToolOutput {
    pub call_id: String,
    pub output: String,
}
impl ToolOutput {
    /// 沿用请求里的ID，方便把结果和请求配对。
    pub fn new(call: &ToolCall, output: impl Into<String>) -> Self {
        Self {
            call_id: call.call_id.clone(),
            output: output.into(),
        }
    }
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

/// run 在以下时点通知程序，方便统计用量或保存进度。事件里的引用只供当次处理使用。
pub enum Event<'a> {
    /// 刚收到模型回复，还没检查格式。即使格式有误，也可以先记录用量。
    Completion(&'a Completion),
    /// 本次模型请求和回复检查已结束。None 表示成功，Some 中是出错原因。
    InferenceFinished(Option<&'a Error>),
    /// 工具请求已暂时写入历史，工具还没开始执行。此时可以保存恢复记录。
    BeforeTools(&'a MessageHistory, &'a [ToolCall]),
    /// 本步结束，循环准备继续。历史里没有还在等结果的工具请求。
    Continue(&'a MessageHistory),
}

/// 谁实现 Runtime，谁就负责告诉 run 怎么准备输入、怎么执行工具。
/// 例如 agent.rs 里的 Agent 实现了 prepare 和 execute，其余方法直接用下面的默认行为。
pub trait Runtime: Send {
    type Model: Model + Send;
    type State: Send + Sync;

    /// 此时上一批工具已全部配对，宿主可以安全追加运行期间收到的输入。
    fn before_step(&mut self, _history: &mut MessageHistory) -> Result<()> {
        Ok(())
    }

    /// 根据当前步数和历史消息，重新准备模型、输入和本步要用的数据。
    /// number 从 1 开始。返回值可以借用 self 和 history，生命周期用 'a 表示。
    fn prepare<'a>(
        &'a mut self,
        number: usize,
        history: &'a MessageHistory,
    ) -> impl Future<Output = Result<Prepared<'a, Self::Model, Self::State>>> + Send;

    /// 默认忽略通知。如果实现者返回 Err，run 会停止。
    fn event(&mut self, _state: &Self::State, _event: Event<'_>) -> Result<()> {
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
    /// 想让模型知道某个工具失败，可以把失败原因写进 ToolOutput，随整批结果返回 Ok。
    /// 直接返回 Err 会结束循环，不会自动重试。
    fn execute(
        &mut self,
        state: &Self::State,
        calls: &[ToolCall],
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
    let mut number = 0;
    loop {
        number += 1;
        // 第 1 步：准备输入，向模型提问。
        runtime.before_step(history)?;
        let (state, response) = {
            let Prepared {
                model,
                input,
                state,
            } = runtime.prepare(number, history).await?;
            (state, model.complete(input).await) // 模型回答
        };
        // 第 2 步：先通知程序收到了回复，再把回复拆成文字回答和工具请求。
        let parsed = match response {
            Ok(completion) => {
                if let Err(error) = runtime.event(&state, Event::Completion(&completion)) {
                    runtime.event(&state, Event::InferenceFinished(Some(&error)))?;
                    return Err(error);
                }
                parse(completion.items) // 解析模型回复
            }
            Err(error) => Err(error),
        };
        runtime.event(&state, Event::InferenceFinished(parsed.as_ref().err()))?; // 通知程序本次模型请求和回复检查已结束，成功传递事件值none
        // 第 3 步：检查请求和解析是否成功。只有空答或截断才会询问 recover。
        // 如果拿到了补救提示，就把它当作用户消息追加，再带着新历史请求模型。
        let reply = match parsed {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(incomplete) = error.downcast_ref::<IncompleteReply>()
                    && let Some(feedback) = runtime.recover(&state, incomplete)
                {
                    history.add_user(&feedback);
                    runtime.event(&state, Event::Continue(history))?;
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
                runtime.event(&state, Event::BeforeTools(batch.history, &reply.calls))?;
                let results = runtime.execute(&state, &reply.calls).await?;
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
        runtime.event(&state, Event::Continue(history))?; // 下一轮循环入口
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

// 在执行任何工具之前，先检查整批回复。
fn parse(output: Vec<Message>) -> Result<Reply> {
    if output.is_empty() {
        return Err(IncompleteReply::Empty.into());
    }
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
