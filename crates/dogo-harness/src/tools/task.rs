//! 任务级权限只能收窄工具范围。展示工具、实际执行及发布时均按当前授权重新核对。
use super::PermissionMode;
use crate::{agent::Policy, store::SqliteStore, workspace::WorkspaceBatch};
use dogo_agent::ToolError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TaskAccess {
    Inspect,
    Review,
    Edit(Vec<String>),
    Verify(String),
    ObserveWindow { pid: i32, window: u32 },
}

impl TaskAccess {
    pub fn permits_path(&self, path: &str) -> bool {
        WorkspaceBatch::safe_path(path)
            && matches!(self,TaskAccess::Edit(roots) if roots.iter().any(|root| {
                root=="." || path==root || path.strip_prefix(root).is_some_and(|rest|rest.starts_with('/'))
            }))
    }
}

pub(crate) struct TaskLimits {
    pub changes: Vec<crate::workspace::Delta>,
    pub source: String,
    pub plan: String,
    pub references: Vec<i64>,
    pub owner: i64,
    pub project: i64,
    pub agent: i64,
    pub lead: i64,
    pub model: String,
    pub access: TaskAccess,
    pub permission: PermissionMode,
}
impl TaskLimits {
    /// 每次实际读取、写入和提交前都重新核对。主持人和执行者的限制同时生效。
    pub(crate) fn check_grants(&self, store: &SqliteStore) -> dogo_agent::Result<()> {
        let owner = store.info(self.owner)?;
        if owner.archived || owner.project_id != Some(self.project) {
            return Err("项目或来源会话已变化".into());
        }
        let lead = store.agent(self.lead)?;
        let actor = store.agent(self.agent)?;
        let parent = store.tool_policy(lead.id)?;
        let tools = store.tool_policy(actor.id)?;
        if actor.id != lead.id
            && (!parent.delegate_task
                || !lead
                    .settings
                    .preferences
                    .permits_target(actor.id, &self.model)
                || !lead
                    .settings
                    .preferences
                    .permits_target(actor.id, &actor.settings.model))
        {
            return Err(dogo_agent::Error::from(format!(
                "请为「{}」开启委派，并允许成员「{}」",
                lead.settings.name, actor.settings.name
            )));
        }
        if !tools.read_file || !parent.read_file {
            return Err(dogo_agent::Error::from(format!(
                "请检查「{}」和主持人的文件读取权限",
                actor.settings.name
            )));
        }
        match &self.access {
            TaskAccess::Edit(paths) => {
                if self.permission == PermissionMode::ReadOnly
                    || !tools.write_file
                    || !parent.write_file
                {
                    return Err(dogo_agent::Error::from(format!(
                        "「{}」或主持人没有文件写入权限，或当前会话为只读",
                        actor.settings.name
                    )));
                }
                if paths.is_empty()
                    || paths.len() > 64
                    || paths
                        .iter()
                        .any(|p| p != "." && !WorkspaceBatch::safe_path(p))
                {
                    return Err(dogo_agent::Error::from(
                        "请指定允许修改的相对文件或目录，整份副本请填 .",
                    ));
                }
            }
            TaskAccess::Verify(command) => {
                if command.trim().is_empty()
                    || command.len() > 8192
                    || self.agent != lead.id
                    || self.permission == PermissionMode::ReadOnly
                    || !tools.run_command
                    || !store.execution_rules(self.agent)?.execution.is_empty()
                {
                    return Err(dogo_agent::Error::from(
                        "验收需要主持人的本机命令权限和有效命令，不允许宿主或外部执行",
                    ));
                }
            }
            TaskAccess::ObserveWindow { pid, window } => {
                if *pid <= 0 || *window == 0 || !tools.computer_use {
                    return Err(dogo_agent::Error::from(
                        "请指定目标窗口并为核对助手开启 Computer Use",
                    ));
                }
            }
            TaskAccess::Inspect | TaskAccess::Review => {}
        }
        Ok(())
    }

    pub(crate) fn authorize(&self, name: &str, args: &Value) -> Result<(), ToolError> {
        let ok = match &self.access {
            TaskAccess::Verify(command) => {
                name == super::RUN_COMMAND && args == &json!({"command":command})
            }
            TaskAccess::ObserveWindow { pid, window } => {
                name == "computer_tools"
                    || (name == "computer_call"
                        && args
                            == &json!({"name":"get_window_state","arguments":{"pid":pid,"window_id":window}}))
            }
            _ => match name {
                "read_file" | "search_files" => true,
                "read_task_result" => !self.references.is_empty(),
                "read_task_change" => !self.changes.is_empty(),
                "write_file" | "edit_file" | "edit_range" | "move_file" | "delete_file" => {
                    args["path"]
                        .as_str()
                        .is_some_and(|p| self.access.permits_path(p))
                        && (name != "move_file"
                            || args["destination"]
                                .as_str()
                                .is_some_and(|p| self.access.permits_path(p)))
                }
                _ => false,
            },
        };
        if ok {
            Ok(())
        } else {
            Err(ToolError::not_executed(
                "操作超出本次任务允许的工具、路径或窗口范围",
            ))
        }
    }
}
