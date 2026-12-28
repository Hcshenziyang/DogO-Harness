//! 每轮独立挂载策略，只提供经过权限过滤的历史。未挂载时仅执行显式窗口限制。
use crate::{
    agent::Preferences,
    runtime::turn::{StepPrompt, TurnContext},
};
use dogo_ai::{Message, ModelInput};
pub type Factory = fn() -> Box<dyn Compression>;
/// 只给策略提供当前请求的视图，不能访问运行队列、存储或未过滤的历史。
pub struct CompressionInput<'a> {
    pub model: &'a str,
    pub preferences: &'a Preferences,
    pub original: &'a [Message],
    pub prompt: &'a mut StepPrompt,
    pub protected: bool,
    pub resume: bool,
    pub replan: bool,
}

pub trait Compression: Send + Sync {
    fn prepare(&mut self, input: CompressionInput<'_>) -> dogo_ai::Result<Assembled>;
}
pub trait Retry: Send + Sync {
    fn reduce(&self, prompt: &mut ModelInput<'_>, error: &dogo_ai::Error) -> dogo_ai::Result<bool>;
}
pub(crate) struct Plan(pub Option<Box<dyn Compression>>);
pub struct Assembled {
    pub messages: Vec<Message>,
    pub omitted: usize,
    pub reads: usize,
    pub tokens: usize,
    pub recovery: Option<Box<dyn Retry>>,
}

impl Plan {
    pub(crate) fn assemble(
        &mut self,
        context: &TurnContext<'_>,
        original: &[Message],
        prompt: &mut StepPrompt,
        replan: bool,
    ) -> dogo_ai::Result<Assembled> {
        let protected = context.review_files.is_some() || context.staged;

        if let Some(plugin) = &mut self.0 {
            return plugin.prepare(CompressionInput {
                model: context.model,
                preferences: context.preferences,
                original,
                prompt,
                protected,
                resume: context.prior_messages > context.offset,
                replan,
            });
        }
        let messages = super::window(
            original,
            context.preferences,
            &prompt.instructions,
            &prompt.definitions,
            context.model,
            protected,
        )?;
        let tokens = serde_json::to_vec(&(&prompt.instructions, &messages, &prompt.definitions))?
            .len()
            .div_ceil(3);
        Ok(Assembled {
            omitted: original.len() - messages.len(),
            messages,
            reads: 0,
            tokens,
            recovery: None,
        })
    }
}
/// 复用同一模型、原工具表和并发许可。只重试推理，不重放工具或重启 Agent Loop。
pub struct ContextRequest<M>(pub M, pub Option<Box<dyn Retry>>);

impl<M: dogo_ai::Model> dogo_ai::Model for ContextRequest<M> {
    async fn complete(&self, mut prompt: ModelInput<'_>) -> dogo_ai::Result<dogo_ai::Completion> {
        let Some(recovery) = &self.1 else {
            return self.0.complete(prompt).await;
        };
        let first = ModelInput {
            model: prompt.model,
            instructions: prompt.instructions.as_ref().into(),
            input: prompt.input.as_ref().into(),
            tools: prompt.tools.as_ref().into(),
            effort: prompt.effort,
            partial: prompt.partial,
        };
        match self.0.complete(first).await {
            Err(e) if recovery.reduce(&mut prompt, &e)? => {
                let mut reply = self.0.complete(prompt).await?;
                reply.retries += 1;
                Ok(reply)
            }
            other => other,
        }
    }
}
