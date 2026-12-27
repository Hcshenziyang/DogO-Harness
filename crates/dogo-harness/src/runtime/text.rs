//! 宿主发起的单次纯文本询问。复用助手身份、模型目录和全局并发限制，独立于会话队列。
use super::{ConversationPort, RunError, RunResult};
use crate::{agent::SettingsExt, model::ModelRef};
use dogo_ai::{Model, ModelInput, TextSink, assistant_text};
use serde_json::{Value, json};

pub struct TextQuery<'a> {
    pub conversation_id: i64,
    pub agent_id: i64,
    pub model: &'a str,
    pub instructions: &'a str,
    pub text: &'a str,
    pub scope: i64,
    pub partial: Option<&'a dyn TextSink>,
}

pub struct TextReply {
    pub text: String,
    pub usage: Value,
}

impl ConversationPort {
    /// 用户直接指定助手和本次模型。只带身份与显式材料，不自动加载其他历史、记忆或工作目录。
    pub async fn query(&self, query: TextQuery<'_>) -> RunResult<TextReply> {
        let runs = &self.runs;
        let model = query.model;
        if query.scope <= 0 || query.text.trim().is_empty() {
            return Err(RunError::invalid("请输入有效的文本与作用域"));
        }
        if ModelRef::parse(model).external_process()
            || !runs.model.choices().0.iter().any(|m| m.id == model)
        {
            return Err(RunError::invalid("请从当前可用的非命令行模型中选择"));
        }
        // 负编号独立于普通会话的正编号，避免复用普通会话的上游标识。
        let mut request = runs
            .model
            .request(-query.scope)
            .await
            .map_err(|_| RunError::Full)?;
        request.pin_model();
        self.check(query.conversation_id)?;
        let settings = runs
            .store
            .agent(query.agent_id)
            .map_err(RunError::agent)?
            .settings;
        let effort = &settings.preferences.effort;
        let effort = if settings.model == model && runs.model.capabilities(model).0.contains(effort)
        {
            effort.as_str()
        } else {
            ""
        };
        let instructions = format!("{}\n{}", settings.model_instructions(), query.instructions);
        let bytes = instructions.len() + query.text.len();
        let result = request
            .complete(ModelInput {
                model,
                effort,
                instructions: instructions.into(),
                input: vec![json!({"type":"message","role":"user","content":query.text})].into(),
                partial: query.partial,
                tools: Default::default(),
            })
            .await
            .map_err(RunError::execution)?;
        let text = result
            .items
            .iter()
            .filter_map(assistant_text)
            .collect::<Vec<_>>()
            .join("\n\n");
        if text.trim().is_empty() {
            return Err(RunError::invalid("模型没有返回可用正文，请重试"));
        }
        Ok(TextReply {
            text,
            usage: result.meter(bytes, None),
        })
    }
}
