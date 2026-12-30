//! Skill 的文档、依赖和声明式验收。调用方只提供已授权的来源。
//! 这里不读取应用配置，不查询数据库，也不发起模型或外部工具调用。
mod catalog;
mod validation;
use serde::{Deserialize, Serialize};

pub use catalog::{
    Available, Change, Index, Library, MAX_SKILLS, Source, catalog, change, discover, valid,
};
pub use validation::OutputCheck;

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillMode {
    #[default]
    Auto,
    Off,
    Selected,
}

pub fn valid_skill(name: &str) -> bool {
    crate::catalog::valid(name.strip_prefix("global/").unwrap_or(name))
}
