//! 助手策略。存储层只记录设置，此处对照模型、成员和授权做运行前校验。
mod preferences;
pub use dogo_skills::{OutputCheck, SkillMode, SkillPlan, Stage, Temporary, Workflow};
pub use dogo_storage::agent::{
    Agent, AgentSettings, AgentSummary, DEFAULT_AGENT_ID, HistoryMode, MEMORY_LIMIT, Preferences,
    ToolPolicy,
};
pub use preferences::Policy;

/// 工作流模板按名字复用成员，不向 Skill 解析器暴露模型、工具授权等额外信息。
pub fn skill_members(agents: &[AgentSummary]) -> Vec<dogo_skills::Member<'_>> {
    agents
        .iter()
        .map(|agent| dogo_skills::Member {
            id: agent.id,
            name: &agent.name,
        })
        .collect()
}

pub trait SettingsExt: Sized {
    fn validate(self) -> Result<Self, &'static str>;
    fn validate_capabilities(self, efforts: &[&str]) -> Result<Self, &'static str>;
    fn model_instructions(&self) -> String;
}

impl SettingsExt for AgentSettings {
    fn validate(self) -> Result<Self, &'static str> {
        let efforts = crate::model::ModelRef::parse(self.model.trim()).efforts();
        self.validate_capabilities(efforts)
    }

    fn validate_capabilities(mut self, efforts: &[&str]) -> Result<Self, &'static str> {
        self.name = self.name.trim().to_owned();
        self.model = self.model.trim().to_owned();
        self.preferences.role = self.preferences.role.trim().to_owned();
        self.preferences.validate_capabilities(efforts)?;
        if self.name.is_empty() || self.model.is_empty() {
            return Err("请填写助手名称和模型 ID");
        }
        if self.memory.chars().count() > MEMORY_LIMIT {
            return Err("私有记忆最多可保存 4000 个字符");
        }
        Ok(self)
    }

    fn model_instructions(&self) -> String {
        let instructions = base_instructions(self);
        #[cfg(feature = "memory")]
        let instructions = dogo_memory::model::with_private(instructions, &self.memory);
        instructions
    }
}

/// 保留助手身份与回复偏好，关闭记忆时不读取私有笔记。
pub(crate) fn base_instructions(settings: &AgentSettings) -> String {
    let mut instructions = settings.instructions.trim().to_owned();
    if !settings.preferences.role.is_empty() {
        instructions.push_str(&format!("\n你的职责：{}", settings.preferences.role));
    }
    instructions
}
