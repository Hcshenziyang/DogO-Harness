//! 执行策略。存储层只记录设置，此处对照模型和授权做运行前校验。
mod preferences;
pub use dogo_skills::SkillMode;
pub use dogo_storage::agent::{
    Agent, AgentSettings, DEFAULT_AGENT_ID, HistoryMode, MEMORY_LIMIT, Preferences, ToolPolicy,
};
pub use preferences::Policy;

pub trait SettingsExt: Sized {
    fn validate(self) -> Result<Self, &'static str>;
    fn validate_capabilities(self, efforts: &[String]) -> Result<Self, &'static str>;
    fn model_instructions(&self) -> String;
}

impl SettingsExt for AgentSettings {
    fn validate(self) -> Result<Self, &'static str> {
        let (efforts, _) = crate::model::ModelRef::parse(self.model.trim()).capabilities();
        self.validate_capabilities(&efforts)
    }

    fn validate_capabilities(mut self, efforts: &[String]) -> Result<Self, &'static str> {
        self.model = self.model.trim().to_owned();
        self.preferences.validate_capabilities(efforts)?;
        if self.model.is_empty() {
            return Err("请选择可用的模型");
        }
        if self.memory.chars().count() > MEMORY_LIMIT {
            return Err("私有记忆最多可保存 4000 个字符");
        }
        Ok(self)
    }

    fn model_instructions(&self) -> String {
        self.instructions.trim().to_owned()
    }
}
