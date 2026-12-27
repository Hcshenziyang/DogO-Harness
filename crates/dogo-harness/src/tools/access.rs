//! 运行中的授权边界。入模时冻结上限，执行前再读取当前设置。审批、发布等等待点后另行复核。
use super::{ToolScope, ToolSnapshot, TurnTools, outcome::fatal};
use crate::agent::Policy;
use crate::agent::{Temporary, ToolPolicy};
use dogo_agent::ToolError;

/// 一项工具只声明所需能力。这里同时定义能力如何进入快照，以及执行时如何收窄。
#[derive(Clone, Copy)]
pub(super) enum Access {
    Read,
    Evidence,
    Changes,
    Create,
    Edit,
    Skill,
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
            Self::Changes => snapshot.changes && snapshot.source().is_some(),
            Self::Evidence => snapshot.evidence && snapshot.source().is_some(),
            Self::Create => snapshot.write_root.is_some(),
            Self::Edit => snapshot.can_write(),
            Self::Skill => snapshot.loadable_skills().next().is_some(),
            Self::Command => snapshot.can_run_command(),
            Self::Service => snapshot.background,
        }
    }

    fn requires_workspace(self) -> bool {
        matches!(
            self,
            Self::Read
                | Self::Evidence
                | Self::Changes
                | Self::Create
                | Self::Edit
                | Self::Skill
                | Self::Command
                | Self::Service
        )
    }

    fn allows(self, policy: &ToolPolicy, _temporary: bool) -> bool {
        match self {
            Self::Read | Self::Evidence | Self::Changes | Self::Skill => policy.read_file,
            Self::Create => policy.write_file,
            Self::Edit => policy.read_file && policy.write_file,
            Self::Command | Self::Service => policy.run_command,
        }
    }

    pub(super) fn authorize(
        self,
        name: &str,
        snapshot: &ToolSnapshot,
        tools: &TurnTools,
    ) -> Result<(), ToolError> {
        if self.requires_workspace()
            && tools.workspace.is_some()
            && !tools.attached().map_err(fatal)?
        {
            return Err(ToolError::not_executed("工作空间已解除关联"));
        }
        if !self.visible(snapshot)
            || !self.allows(
                &tools.effective_policy().map_err(fatal)?,
                tools.temporary.is_some(),
            )
        {
            return Err(ToolError::not_executed(format!(
                "本次请求没有可用的已授权工具 {name}"
            )));
        }
        Ok(())
    }
}

impl TurnTools {
    pub fn allow_publish(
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
                let policy = self.store.tool_policy(*id)?;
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

    pub(crate) fn check_delegation(&self) -> Result<(), String> {
        // 模型并发名额可能要等很久。排队时被撤销的邀请不能在拿到名额后继续发出。
        if self.invitation_id.is_some() {
            let valid = || -> rusqlite::Result<bool> {
                let Some(parent) = self.parent else {
                    return Ok(false);
                };
                Ok(
                    self.permission_mode() != Some(super::PermissionMode::ReadOnly)
                        && self.store.tool_policy(parent.agent_id)?.delegate_task
                        && self.permits_child(parent.agent_id)?
                        && (self.temporary.is_some()
                            || self.store.agent(self.agent_id)?.settings.model == self.model)
                        && (self.workspace.is_none() || self.attached()?),
                )
            };
            if !valid().map_err(|e| e.to_string())? {
                return Err("协助成员、模型、委派权限或工作目录已变化".into());
            }
        }
        if let Some(role) = &self.temporary {
            let policy = self
                .store
                .tool_policy(self.agent_id)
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
        let mut policy = self.store.tool_policy(self.agent_id)?;
        if self.invitation_id.is_some() {
            policy.computer_use = false;
        }
        if let Some(limit) = self.parent {
            let mut parent = self.store.tool_policy(limit.agent_id)?;
            parent.delegate_task &= self.permits_child(limit.agent_id)?;
            policy.read_file &= limit.read && parent.read_file && parent.delegate_task;
            policy.write_file &=
                self.isolated.is_some() && limit.write && parent.write_file && parent.delegate_task;
            policy.run_command &= self.isolated.is_some()
                && !limit.read_only
                && limit.command
                && policy.read_file
                && parent.run_command
                && parent.delegate_task
                && self.store.execution_rules(self.agent_id)?.child_commands
                && self.store.execution_rules(limit.agent_id)?.child_commands;
            policy.delegate_task &=
                parent.delegate_task && self.preferences.max_depth > 1 && !limit.read_only;
            if let Some(role) = &self.temporary {
                policy.run_command &= role.commands;
                policy.delegate_task = false;
            }
        }
        if let Some(task) = &self.task {
            use super::TaskAccess;
            let allowed = task.check_grants(&self.store).is_ok() && self.isolated.is_some();
            policy.delegate_task = false;
            policy.read_file &= allowed && !matches!(task.access, TaskAccess::ObserveWindow { .. });
            policy.write_file &=
                allowed && matches!(task.access, TaskAccess::Edit(_) | TaskAccess::Verify(_));
            policy.run_command &= allowed && matches!(task.access, TaskAccess::Verify(_));
            policy.computer_use &=
                allowed && matches!(task.access, TaskAccess::ObserveWindow { .. });
        }
        Ok(policy)
    }

    pub(super) fn mcp_allowed(&self) -> rusqlite::Result<bool> {
        if self.task.is_some() {
            return Ok(false);
        }
        let Some(parent) = self.parent else {
            return Ok(self.isolated.is_none());
        };
        if self.isolated.is_none()
            || parent.read_only
            || !self.store.execution_rules(self.agent_id)?.child_mcp
            || self.temporary.as_ref().is_some_and(|role| !role.mcp)
        {
            return Ok(false);
        }
        let prior = self.store.execution_rules(parent.agent_id)?;
        Ok(prior.child_mcp
            && self.store.tool_policy(parent.agent_id)?.delegate_task
            && self.permits_child(parent.agent_id)?)
    }

    pub(super) fn attached(&self) -> rusqlite::Result<bool> {
        let Some(space) = &self.workspace else {
            return Ok(false);
        };
        Ok(self
            .store
            .available_workspaces(self.project)?
            .contains(space))
    }
}
