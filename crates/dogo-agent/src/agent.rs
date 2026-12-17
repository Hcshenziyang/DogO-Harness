use crate::{
    Event, EventSink, MessageHistory, Prepared, Result, Runtime, ToolCall, ToolError, ToolOutput,
};
use dogo_ai::{Model, ModelInput};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};

type ToolResult = std::result::Result<String, ToolError>;
type Job = Pin<Box<dyn Future<Output = ToolResult> + Send>>;
type Invoke = Box<dyn Fn(&str) -> Job + Send + Sync>;

/// 嵌入式用法的工具。parameters 描述给模型看，实际参数由 A 的反序列化规则校验。
pub struct Tool {
    name: String,
    definition: Value,
    invoke: Invoke,
}

impl Tool {
    pub fn new<A, F, Fut>(name: &str, description: &str, parameters: Value, invoke: F) -> Self
    where
        A: DeserializeOwned + Send + 'static, // 工具参数类型。必须可反序列化、可 Send（线程间传递）。
        F: Fn(A) -> Fut + Send + Sync + 'static, // 工具调用函数。必须可 Send、可 Sync。
        Fut: Future<Output = ToolResult> + Send + 'static, // 工具调用函数返回的 Future。必须可 Send。
    {
        let invoke = Arc::new(invoke);
        Self {
            name: name.to_owned(),
            definition: json!({
                "type":"function", "name":name, "description":description, "parameters":parameters,
            }),
            invoke: Box::new(move |raw| {
                let args = if raw.trim_start().starts_with('{') {
                    serde_json::from_str::<A>(raw)
                        .map_err(|e| ToolError::not_executed(format!("工具参数无效：{e}")))
                } else {
                    Err(ToolError::not_executed("工具参数必须是 JSON 对象"))
                };
                let invoke = Arc::clone(&invoke);
                Box::pin(async move { invoke(args?).await })
            }),
        }
    }
}

/// 一个模型与一组预先授权的工具。多次调用可复用同一份历史，也可分别传入独立历史。
/// 需要在执行时看权限、询问用户或写恢复点时，请直接实现 Runtime。
pub struct Agent<'m, M> {
    model: &'m M,
    model_id: &'m str,
    tools: HashMap<String, Invoke>,
    definitions: Vec<Value>,
    pub instructions: String,
}

impl<'m, M: Model> Agent<'m, M> {
    pub fn new(model: &'m M, model_id: &'m str, tools: Vec<Tool>) -> Result<Self> {
        let mut registered = HashMap::new();
        let mut definitions = Vec::with_capacity(tools.len());
        for tool in tools {
            if tool.name.trim().is_empty() || registered.insert(tool.name, tool.invoke).is_some() {
                return Err("工具名称不能为空或重复".into());
            }
            definitions.push(tool.definition);
        }
        Ok(Self {
            model,
            model_id,
            tools: registered,
            definitions,
            instructions: String::new(),
        })
    }

    pub async fn run(&mut self, history: &mut MessageHistory, input: &str) -> Result<String> {
        self.run_with_events(history, input, &()).await
    }

    pub async fn run_with_events(
        &mut self,
        history: &mut MessageHistory,
        input: &str,
        events: &dyn EventSink,
    ) -> Result<String> {
        history.add_user(input);
        crate::run_with_events(self, history, events).await
    }
}

/// 实现 Runtime 以便直接使用 Agent。prepare 生成模型输入，execute 执行工具调用。
impl<'m, M: Model> Runtime for Agent<'m, M> {
    type Model = &'m M;
    type State = ();

    /// 生成模型输入，返回模型和状态。状态可用于 execute。
    async fn prepare<'a>(
        &'a mut self,
        _number: usize,
        history: &'a MessageHistory,
    ) -> Result<Prepared<'a, Self::Model, ()>> {
        Ok(Prepared {
            model: self.model,
            input: ModelInput {
                model: self.model_id,
                instructions: self.instructions.as_str().into(),
                input: history.messages().into(),
                tools: self.definitions.as_slice().into(),
                ..Default::default()
            },
            state: (),
        })
    }
    /// 调用 ID 已整批检查。参数错误只影响对应调用，其余工具仍按原顺序执行。
    async fn execute(
        &mut self,
        _: &(),
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> Result<Vec<ToolOutput>> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            events.emit(Event::ToolStarted(call));
            let result = match self.tools.get(&call.name) {
                Some(invoke) => invoke(&call.arguments).await,
                None => Err(ToolError::not_executed(format!("未注册工具 {}", call.name))),
            };
            let output = ToolOutput::resolve(call, result)?;
            events.emit(Event::ToolFinished(&output));
            results.push(output);
        }
        Ok(results)
    }
}
