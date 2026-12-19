//! 多 Agent 分工、规划、依赖调度、交接和合并决策。
//! 子助手如何执行、取消及鉴权仍由 runtime 提供。
pub(crate) mod actions;
pub(crate) mod control;
pub(crate) mod dialogue;
pub(crate) mod team;
pub(crate) mod workflow;
