//! 运行中的授权边界。入模时冻结上限，执行前再读取当前设置。审批、发布等等待点后另行复核。
use super::{ToolScope, ToolSnapshot, TurnTools, outcome::fatal};
use crate::agent::ToolPolicy;
use dogo_agent::ToolError;

/// 一项工具只声明所需能力。这里同时定义能力如何进入快照，以及执行时如何收窄。
#[derive(Clone, Copy)]
pub(super) enum Access {
    Read,
    Git,
    WebSearch,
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
            Self::WebSearch => snapshot.web_search,
            Self::Read => snapshot.source().is_some(),
            Self::Git => snapshot.git_workspace.is_some() && snapshot.source().is_some(),
            Self::Create => snapshot.write_root.is_some(),
            Self::Edit => snapshot.can_write(),
            Self::Skill => snapshot.loadable_skills().next().is_some(),
            Self::Command => snapshot.can_run_command(),
            Self::Service => snapshot.background,
        }
    }

    fn allows(self, policy: &ToolPolicy) -> bool {
        match self {
            Self::WebSearch => policy.web_search != Some(false),
            Self::Read | Self::Git | Self::Skill => policy.read_file,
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
        if tools.workspace.is_some() && !tools.attached().map_err(fatal)? {
            return Err(ToolError::not_executed("工作空间已解除关联"));
        }
        if matches!(self, Self::Git)
            && (!tools.real_workspace() || tools.workspace != snapshot.git_workspace)
        {
            return Err(ToolError::not_executed("本次绑定的 Git 工作区已变化"));
        }
        if !self.visible(snapshot)
            || !self.allows(
                &tools
                    .policy_at(tools.permissions.for_snapshot(snapshot.mode))
                    .map_err(fatal)?,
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
    pub(super) fn policy_at(
        &self,
        mode: Option<super::PermissionMode>,
    ) -> rusqlite::Result<ToolPolicy> {
        let mut policy = self.store.tool_policy(self.agent_id)?;
        if mode == Some(super::PermissionMode::ReadOnly) {
            policy.write_file = false;
            policy.run_command = false;
            policy.auto_directory_queries = false;
            policy.computer_use = false;
        }
        Ok(policy)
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
