//! 项目与工作空间关联校验，以及候选变更的安全写回。
//! SQLite 和文件版本实现仍由 dogo-storage 提供。
mod publication;

use crate::runtime::{RunError, RunResult, RunService};
pub(crate) use dogo_storage::project::Project;
pub(crate) use publication::{Pending, Publication};

impl RunService {
    /// 默认目录只属于独立会话。恢复和计划任务保存的 ID 也必须仍在可用范围内。
    pub(crate) fn resolve_workspace(
        &self,
        project: Option<i64>,
        selected: Option<i64>,
        scheduled: bool,
    ) -> RunResult<Option<i64>> {
        let spaces = self.store.available_workspaces(project)?;
        match selected {
            Some(id) if spaces.iter().any(|space| space.id == id) => Ok(Some(id)),
            None if spaces.len() == 1 => Ok(Some(spaces[0].id)),
            _ if scheduled && !spaces.is_empty() => Err(RunError::invalid("请选择任务工作目录")),
            Some(_) => Err(RunError::invalid("工作目录已变更或不属于当前会话")),
            None => Ok(None),
        }
    }
}
