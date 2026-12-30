//! 项目删除与工作空间关联校验。
//! SQLite 和文件版本实现仍由 dogo-storage 提供。

use crate::runtime::{RunError, RunResult, RunService};
pub(crate) use dogo_storage::project::Project;

impl RunService {
    pub(crate) fn prepare_default_workspace(&self) -> RunResult<()> {
        self.store.prepare_default_workspace().map_err(|error| {
            RunError::conflict(format!(
                "无法打开默认工作目录 ~/Documents/DogO，请检查“文稿”访问权限和目录状态：{error}"
            ))
        })
    }

    /// 与受理互斥，避免在读取会话归属和登记运行之间切换项目。
    pub fn delete_project(&self, project: i64) -> RunResult<()> {
        self.with_queues(|queues| {
            if self.tools.sessions.has_live_process(None, Some(project)) {
                return Err(RunError::conflict("请先停止项目中的后台进程"));
            }
            match self.store.delete_project(project) {
                Ok(Some(chats)) => {
                    for chat in chats {
                        self.revoke_reviews(queues, Some(chat));
                        queues.clear_failure(chat);
                        self.notify_conversation(chat);
                    }
                    Ok(())
                }
                Ok(None) => Err(RunError::conflict(
                    "请先结束项目中的活动或暂停任务，并取消待执行计划",
                )),
                Err(rusqlite::Error::QueryReturnedNoRows) => {
                    Err(RunError::Missing("项目不存在".into()))
                }
                Err(error) => Err(error.into()),
            }
        })
    }

    /// 显式选择优先于项目默认目录。恢复和计划任务保存的 ID 也必须仍在可用范围内。
    pub fn resolve_workspace(
        &self,
        project: Option<i64>,
        selected: Option<i64>,
        require_selection: bool,
    ) -> RunResult<Option<i64>> {
        let (spaces, default) = match project {
            Some(id) => self.store.project_workspace_choices(id)?,
            None => {
                let spaces = self.store.available_workspaces(None)?;
                let default = spaces.first().map(|space| space.id);
                (spaces, default)
            }
        };
        match selected {
            Some(id) if spaces.iter().any(|space| space.id == id) => Ok(Some(id)),
            None if default.is_some() => Ok(default),
            _ if require_selection && !spaces.is_empty() => {
                Err(RunError::invalid("请选择任务工作目录"))
            }
            Some(_) => Err(RunError::invalid("工作目录已变更或不属于当前会话")),
            None => Ok(None),
        }
    }
}
