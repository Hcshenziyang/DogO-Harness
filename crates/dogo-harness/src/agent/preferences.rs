use super::{Preferences, SkillMode};
use crate::model::ModelRef;
use dogo_skills::valid_skill;

/// 执行时根据已选模型与当前技能权限核对配置。
pub trait Policy {
    fn permits_skill(&self, name: &str) -> bool;
    fn validate(&self, model: &str) -> Result<(), &'static str> {
        let (efforts, _) = ModelRef::parse(model).capabilities();
        self.validate_capabilities(&efforts)
    }
    fn validate_capabilities(&self, efforts: &[String]) -> Result<(), &'static str>;
}

impl Policy for Preferences {
    /// 项目技能可随项目自动发现。全局目录跨项目共享，必须由助手显式绑定。
    fn permits_skill(&self, name: &str) -> bool {
        match self.skill_mode {
            SkillMode::Off => false,
            SkillMode::Auto if !name.starts_with("global/") => true,
            _ => self.skills.contains(name),
        }
    }

    fn validate_capabilities(&self, efforts: &[String]) -> Result<(), &'static str> {
        if !self.effort.is_empty() && !efforts.iter().any(|known| known == &self.effort) {
            return Err("请为所选模型重新选择思考强度");
        }
        if self.skills.len() > 128 || !self.skills.iter().all(|s| valid_skill(s)) {
            return Err("技能名称需与目录一致，全局技能使用 global/名称");
        }
        Ok(())
    }
}
