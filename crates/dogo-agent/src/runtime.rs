use crate::{Error, MessageHistory, Result, ToolCall};
use dogo_ai::{Completion, IncompleteReply, Message, Model, ModelInput, assistant_text};
use serde::Deserialize;
use serde_json::json;
use std::{collections::HashSet, future::Future};

/// 本次推理的模型、输入和宿主状态。模型可持有并发许可，调用完成即释放。
/// state 随响应交给同一批工具，供宿主复核快照，下一步必须重新准备。
pub struct Prepared<'a, M, S> {
    pub model: M,
    pub input: ModelInput<'a>,
    pub state: S,
}

#[derive(Debug)]
pub struct ToolOutput {
    pub call_id: String,
    pub output: String,
}

impl ToolOutput {
    pub fn new(call: &ToolCall, output: impl Into<String>) -> Self {
        Self {
            call_id: call.call_id.clone(),
            output: output.into(),
        }
    }
}

/// 宿主在产生工具副作用前检查整个响应。控制动作可以直接返回匹配的结果或交接正文。
pub enum Decision {
    /// 普通回答或交给工具执行器。
    Proceed,
    /// 宿主已处理本批，按调用 ID 回填，不能再交给普通工具执行器。
    Results(Vec<ToolOutput>),
    /// 宿主接受的最终交接正文。原始控制调用不会进入下一轮历史。
    Answer(String),
    /// 丢弃整批，宿主在下一次 prepare 中提供纠错信息。仍计入步数。
    Retry,
}

pub enum Finish {
    Accept(String),
    /// 保留上一条回答，追加反馈后重新推理。
    Revise(String),
}

/// 事件仅借用数据，宿主可据此计量、审计和记录检查点。事件处理失败会停止本轮。
pub enum Event<'a> {
    /// 先记原始模型用量，即使后续发现这批工具参数无效。
    Completion(&'a Completion),
    /// 完成响应结构校验，尚未分派工具。
    InferenceFinished(Option<&'a Error>),
    /// 已追加完整调用请求，尚未执行工具。
    BeforeTools(&'a MessageHistory, &'a [ToolCall]),
    /// 本步已完成，历史中没有悬空的工具调用。
    Continue(&'a MessageHistory),
}

/// 宿主提供本步的资源和行为。模型看不到宿主的 State。
pub trait Runtime: Send {
    type Model: Model + Send;
    type State: Send + Sync;

    /// 此时上一批工具已全部配对，宿主可以安全追加运行期间收到的输入。
    fn before_step(&mut self, _history: &mut MessageHistory) -> Result<()> {
        Ok(())
    }

    /// 每一步重新准备输入和权限状态。返回的模型对象只活到本次 complete 结束。
    fn prepare<'a>(
        &'a mut self,
        number: usize,
        history: &'a MessageHistory,
    ) -> impl Future<Output = Result<Prepared<'a, Self::Model, Self::State>>> + Send;

    fn event(&mut self, _state: &Self::State, _event: Event<'_>) -> Result<()> {
        Ok(())
    }

    /// 仅空答与截断可进入此钩子，已经发出的工具操作不能从这里自动重试。
    fn recover(&mut self, _state: &Self::State, _reason: &IncompleteReply) -> Option<String> {
        None
    }

    /// 先判断本批能否执行。仅控制动作可以直接返回 Results，普通工具交给 execute。
    fn decide(
        &mut self,
        _state: &Self::State,
        _history: &MessageHistory,
        _output: &[Message],
        _calls: &[ToolCall],
    ) -> impl Future<Output = Result<Decision>> + Send {
        std::future::ready(Ok(Decision::Proceed))
    }

    /// 工具可以乱序完成，每条结果必须保留请求 ID。失败后内核不会自动重放。
    fn execute(
        &mut self,
        state: &Self::State,
        calls: &[ToolCall],
    ) -> impl Future<Output = Result<Vec<ToolOutput>>> + Send;

    fn finish(&mut self, _state: &Self::State, answer: String) -> Result<Finish> {
        Ok(Finish::Accept(answer))
    }
}

/// 从已有历史继续。max_steps 统计模型请求步，控制动作、空答补救与返工同样占用额度。
pub async fn run<R: Runtime>(
    runtime: &mut R,
    history: &mut MessageHistory,
    max_steps: usize,
) -> Result<String> {
    for number in 1..=max_steps {
        runtime.before_step(history)?;
        // 资源生命周期只覆盖推理。不得持有模型名额等待用户、外部工具或子回合。
        let (state, response) = {
            let Prepared {
                model,
                input,
                state,
            } = runtime.prepare(number, history).await?;
            (state, model.complete(input).await)
        };
        let parsed = match response {
            Ok(completion) => {
                // 宿主拒绝时只记失败。即使错误类型相同，也不能按模型空答补救。
                if let Err(error) = runtime.event(&state, Event::Completion(&completion)) {
                    runtime.event(&state, Event::InferenceFinished(Some(&error)))?;
                    return Err(error);
                }
                parse(completion.items)
            }
            Err(error) => Err(error),
        };
        runtime.event(&state, Event::InferenceFinished(parsed.as_ref().err()))?;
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
        if let Some(text) = answer {
            match runtime.finish(&state, text)? {
                Finish::Accept(result) => return Ok(result),
                Finish::Revise(feedback) => history.add_user(&feedback),
            }
        }
        runtime.event(&state, Event::Continue(history))?;
    }
    Err("达到本次任务的模型步数上限".into())
}

struct Reply {
    output: Vec<Message>,
    calls: Vec<ToolCall>,
    answer: Option<String>,
}

fn parse(output: Vec<Message>) -> Result<Reply> {
    if output.is_empty() {
        return Err(IncompleteReply::Empty.into());
    }
    let calls = output
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(ToolCall::deserialize)
        .collect::<std::result::Result<Vec<_>, _>>()?;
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
