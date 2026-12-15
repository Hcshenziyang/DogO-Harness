//! 运行中的授权边界。入模时冻结上限，执行前再读取当前设置。审批、发布等等待点后另行复核。
use super::{ToolScope, ToolSnapshot, TurnTools};
use crate::agent::Policy;
use crate::agent::{Temporary, ToolPolicy};

/// 一项工具只声明所需能力。这里同时定义能力如何进入快照，以及执行时如何收窄。
#[derive(Clone, Copy)]
pub(super) enum Access {
    Read,
    Create,
    Edit,
    Skill,
    PrivateMemory,
    ReadNote,
    WriteNote,
    Command,
    Service,
}

impl Access {
    pub(super) fn visible(self, snapshot: &ToolSnapshot) -> bool {
        if snapshot.scope == ToolScope::Summary {
            return false;
        }
        match self {
            Self::Read => snapshot.source().is_some(),
            Self::Create => snapshot.write_root.is_some(),
            Self::Edit => snapshot.can_write(),
            Self::Skill => snapshot.loadable_skills().next().is_some(),
            Self::PrivateMemory => snapshot.memory_update,
            Self::ReadNote => snapshot.notes.names().next().is_some(),
            Self::WriteNote => snapshot.memory_update && snapshot.notes.enabled(),
            Self::Command => snapshot.can_run_command(),
            Self::Service => snapshot.background,
        }
    }

    fn requires_workspace(self) -> bool {
        matches!(
            self,
            Self::Read | Self::Create | Self::Edit | Self::Skill | Self::Command | Self::Service
        )
    }

    fn allows(self, policy: &ToolPolicy, temporary: bool) -> bool {
        match self {
            Self::Read | Self::Skill => policy.read_file,
            Self::Create => policy.write_file,
            Self::Edit => policy.read_file && policy.write_file,
            Self::PrivateMemory | Self::WriteNote => policy.memory_update,
            // 文件名和所属记忆目录由文档处理器按参数再核对。
            Self::ReadNote => !temporary,
            Self::Command | Self::Service => policy.run_command,
        }
    }

    pub(super) fn authorize(
        self,
        name: &str,
        snapshot: &ToolSnapshot,
        tools: &TurnTools,
    ) -> Result<(), String> {
        if self.requires_workspace()
            && tools.workspace.is_some()
            && !tools.attached().map_err(|e| e.to_string())?
        {
            return Err("工作空间已解除关联".into());
        }
        if !self.visible(snapshot)
            || !self.allows(
                &tools.effective_policy().map_err(|e| e.to_string())?,
                tools.temporary.is_some(),
            )
        {
            return Err(format!("本次请求没有可用的已授权工具 {name}"));
        }
        Ok(())
    }
}

impl TurnTools {
    pub(crate) fn allow_publish(
        &self,
        writers: &std::collections::BTreeSet<i64>,
        roles: &[Temporary],
    ) -> Result<(), String> {
        let valid = || -> rusqlite::Result<bool> {
            let parent = self.effective_policy()?;
            if !parent.delegate_task
                || !parent.read_file
                || !parent.write_file
                || !self.attached()?
            {
                return Ok(false);
            }
            let settings = self.store.agent(self.agent_id)?.settings;
            if roles
                .iter()
                .any(|role| !settings.preferences.permits_role(role))
            {
                return Ok(false);
            }
            for id in writers {
                let policy = self.store.effective_tools(*id, self.project)?;
                let allowed = if *id == self.agent_id {
                    settings.preferences.allow_temporary
                } else {
                    settings
                        .preferences
                        .permits_target(*id, &self.store.agent(*id)?.settings.model)
                };
                if !allowed || !policy.read_file || !policy.write_file {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        if !valid().map_err(|e| e.to_string())? {
            return Err("合并前工作目录、协作成员或读写授权已变更，未发布".into());
        }
        Ok(())
    }

    fn permits_child(&self, parent: i64) -> rusqlite::Result<bool> {
        let prefs = self.store.agent_preferences(parent)?;
        if let Some(role) = &self.temporary {
            return Ok(parent == self.agent_id && prefs.permits_role(role));
        }
        Ok(prefs.permits_target(
            self.agent_id,
            &self.store.agent(self.agent_id)?.settings.model,
        ))
    }

    pub(crate) fn check_temporary(&self) -> Result<(), String> {
        if let Some(role) = &self.temporary {
            let policy = self
                .store
                .effective_tools(self.agent_id, self.project)
                .map_err(|e| e.to_string())?;
            if !policy.delegate_task
                || !self
                    .permits_child(self.agent_id)
                    .map_err(|e| e.to_string())?
                || (!role.skills.is_empty() && !policy.read_file)
                || (self.workspace.is_some() && !self.attached().map_err(|e| e.to_string())?)
            {
                return Err("临时助手、模型、技能或工作目录授权已变更".into());
            }
        }
        Ok(())
    }

    pub(super) fn effective_policy(&self) -> rusqlite::Result<ToolPolicy> {
        let mut policy = self.store.effective_tools(self.agent_id, self.project)?;
        if let Some(limit) = self.parent {
            let mut parent = self.store.effective_tools(limit.agent_id, self.project)?;
            parent.delegate_task &= self.permits_child(limit.agent_id)?;
            policy.memory_update &= limit.memory && parent.memory_update && parent.delegate_task;
            policy.read_file &= limit.read && parent.read_file && parent.delegate_task;
            policy.write_file &=
                self.isolated.is_some() && limit.write && parent.write_file && parent.delegate_task;
            policy.run_command &= self.isolated.is_some()
                && !limit.read_only
                && limit.command
                && policy.read_file
                && parent.run_command
                && parent.delegate_task
                && self
                    .store
                    .project_rules(self.agent_id, self.project)?
                    .child_commands
                && self
                    .store
                    .project_rules(limit.agent_id, self.project)?
                    .child_commands;
            policy.delegate_task &=
                parent.delegate_task && self.preferences.max_depth > 1 && !limit.read_only;
            if let Some(role) = &self.temporary {
                policy.run_command &= role.commands;
                policy.memory_update = false;
                policy.delegate_task = false;
            }
        }
        Ok(policy)
    }

    pub(super) fn mcp_allowed(&self) -> rusqlite::Result<bool> {
        let rules = self.store.project_rules(self.agent_id, self.project)?;
        if !rules.mcp {
            return Ok(false);
        }
        let Some(parent) = self.parent else {
            return Ok(self.isolated.is_none());
        };
        if self.isolated.is_none()
            || parent.read_only
            || !rules.child_mcp
            || self.temporary.as_ref().is_some_and(|role| !role.mcp)
        {
            return Ok(false);
        }
        let prior = self.store.project_rules(parent.agent_id, self.project)?;
        Ok(prior.mcp
            && prior.child_mcp
            && self
                .store
                .effective_tools(parent.agent_id, self.project)?
                .delegate_task
            && self.permits_child(parent.agent_id)?)
    }

    pub(super) fn attached(&self) -> rusqlite::Result<bool> {
        let Some((project, space)) = self.workspace else {
            return Ok(false);
        };
        Ok(self
            .store
            .project_workspaces(project)?
            .iter()
            .any(|w| w.id == space && Some(&w.root) == self.workspace_root.as_ref()))
    }
}
