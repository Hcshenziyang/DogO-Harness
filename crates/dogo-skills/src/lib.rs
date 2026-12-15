//! Skill 的文档、依赖、工作流和声明式验收。调用方只提供已授权的来源。
//! 这里不读取应用配置，不查询数据库，也不发起模型或外部工具调用。
mod catalog;
mod plan;
mod validation;
mod workflow;

pub use catalog::{
    Available, Change, Index, Library, MAX_SKILLS, Source, catalog, change, discover, valid,
    workflow,
};
pub use plan::{Member, SkillPlan};
pub use validation::OutputCheck;
pub use workflow::{SkillMode, Stage, Temporary, Workflow, valid_skill};
