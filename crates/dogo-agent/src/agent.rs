use crate::{MessageHistory, Prepared, Result, Runtime, ToolCall, ToolOutput};
use dogo_ai::{Model, ModelInput};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};

type Job = Pin<Box<dyn Future<Output = Result<String>> + Send>>;
type PrepareTool = Box<dyn Fn(&str) -> Result<Job> + Send + Sync>;

/// 嵌入式用法的工具。parameters 描述给模型看，实际参数由 A 的反序列化规则校验。
pub struct Tool {
    name: String,
    definition: Value,
    prepare: PrepareTool,
}

impl Tool {
    pub fn new<A, F, Fut>(name: &str, description: &str, parameters: Value, invoke: F) -> Self
    where
        A: DeserializeOwned + Send + 'static, // 工具参数类型。必须可反序列化、可 Send（线程间传递）。
        F: Fn(A) -> Fut + Send + Sync + 'static, // 工具调用函数。必须可 Send、可 Sync。
        Fut: Future<Output = Result<String>> + Send + 'static, // 工具调用函数返回的 Future。必须可 Send。
    {
        let invoke = Arc::new(invoke);
        Self {
            name: name.to_owned(),
            definition: json!({
                "type":"function", "name":name, "description":description, "parameters":parameters,
            }),
            prepare: Box::new(move |raw| {
                if !raw.trim_start().starts_with('{') {
                    return Err("工具参数必须是 JSON 对象".into());
                }
                let args: A = serde_json::from_str(raw)?;
                let invoke = Arc::clone(&invoke);
                Ok(Box::pin(async move { invoke(args).await }))
            }),
        }
    }
}

/// 一个模型与一组预先授权的工具。多次调用可复用同一份历史，也可分别传入独立历史。
/// 需要在执行时看权限、询问用户或写恢复点时，请直接实现 Runtime。
pub struct Agent<'m, M> {
    model: &'m M,
    model_id: &'m str,
    tools: HashMap<String, PrepareTool>,
    definitions: Vec<Value>,
    pub instructions: String,
}

impl<'m, M: Model> Agent<'m, M> {
    pub fn new(model: &'m M, model_id: &'m str, tools: Vec<Tool>) -> Result<Self> {
        let mut registered = HashMap::new();
        let mut definitions = Vec::with_capacity(tools.len());
        for tool in tools {
            if tool.name.trim().is_empty() || registered.insert(tool.name, tool.prepare).is_some() {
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
        history.add_user(input);
        crate::run(self, history).await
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
    /// 执行工具调用，返回结果。状态由 prepare 返回。
    async fn execute(&mut self, _: &(), calls: &[ToolCall]) -> Result<Vec<ToolOutput>> {
        let mut jobs = Vec::with_capacity(calls.len());
        for call in calls {
            let prepare = self
                .tools
                .get(&call.name)
                .ok_or_else(|| format!("未注册工具 {}", call.name))?;
            jobs.push((call, prepare(&call.arguments)?));
        }
        let mut results = Vec::with_capacity(jobs.len());
        for (call, job) in jobs {
            results.push(ToolOutput::new(call, job.await?));
        }
        Ok(results)
    }
}
