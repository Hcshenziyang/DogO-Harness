//! 项目绑定的插件任务。宿主限定会话、模型、工具和候选目录，调用者决定何时投递及如何使用结果。
mod candidate;
use super::{
    ConversationPort, RunError, RunResult, RunService,
    delivery::{Action, Delivery, DeliveryReceipt, Destination, Target},
};
pub use crate::tools::{PermissionMode, TaskAccess};
use crate::{model::ModelRef, tools::TaskLimits, workspace::WorkspaceBatch};
use dogo_storage::{PlanWrite, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectScope {
    pub owner: i64,
    pub project: i64,
    pub workspace: i64,
    pub root: String,
    pub version: String,
    pub files: usize,
    pub bytes: usize,
    pub skipped: usize,
    pub examples: Vec<String>,
    pub lead: i64,
    pub permission: PermissionMode,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TaskSpec {
    pub scope: ProjectScope,
    pub source: String,
    pub plan: String,
    pub slot: String,
    pub agent: i64,
    pub model: String,
    pub access: TaskAccess,
    /// 仅接受同一计划中成功交付的上游运行号，输入版本由宿主重建。
    pub inputs: Vec<i64>,
    pub references: Vec<i64>,
}

pub struct TaskRequest<'a> {
    pub plan: &'a str,
    pub key: &'a str,
    pub slot: String,
    pub chat: Option<i64>,
    pub agent: i64,
    pub model: &'a str,
    pub access: TaskAccess,
    pub inputs: Vec<i64>,
    pub references: Vec<i64>,
    pub text: String,
}

impl ProjectScope {
    pub(crate) fn check(&self, store: &SqliteStore) -> RunResult<()> {
        let owner = store.info(self.owner)?;
        if owner.archived
            || owner.parent_conversation_id.is_some()
            || owner.project_id != Some(self.project)
            || !store
                .available_workspaces(Some(self.project))?
                .iter()
                .any(|w| w.id == self.workspace && w.root == self.root)
        {
            return Err(RunError::conflict(
                "来源会话或项目工作目录已变化，请重新选择",
            ));
        }
        Ok(())
    }
}

impl TaskSpec {
    pub(crate) fn limits(&self) -> TaskLimits {
        TaskLimits {
            changes: vec![],
            source: self.source.clone(),
            plan: self.plan.clone(),
            references: self.references.clone(),
            owner: self.scope.owner,
            project: self.scope.project,
            agent: self.agent,
            lead: self.scope.lead,
            model: self.model.clone(),
            access: self.access.clone(),
            permission: self.scope.permission,
        }
    }

    pub(crate) fn check_grants(&self, store: &SqliteStore) -> RunResult<()> {
        self.scope.check(store)?;
        self.limits()
            .check_grants(store)
            .map_err(RunError::conflict)
    }

    pub(super) fn check(&self, service: &RunService) -> RunResult<()> {
        self.check_grants(&service.store)?;
        let model = ModelRef::parse(&self.model);
        if model.external_process()
            || !model.supports_tools()
            || !service.model.choices().0.iter().any(|m| m.id == self.model)
        {
            return Err(RunError::invalid(
                "项目任务需要支持工具调用且当前可用的非命令行模型",
            ));
        }
        if matches!(self.access, TaskAccess::ObserveWindow { .. })
            && !service.tools.capabilities.computer_driver
        {
            return Err(RunError::invalid("当前客户端未启用桌面驱动"));
        }
        if matches!(self.access, TaskAccess::Edit(_) | TaskAccess::Verify(_))
            && self.mode(service) == PermissionMode::ReadOnly
        {
            return Err(RunError::conflict("当前自动任务权限为只读，无法开发或验证"));
        }
        Ok(())
    }

    pub(super) fn mode(&self, service: &RunService) -> PermissionMode {
        use PermissionMode::*;
        let limits = [
            self.scope.permission,
            service.mode(self.agent),
            service.mode(self.scope.lead),
        ];
        if !matches!(self.access, TaskAccess::Edit(_) | TaskAccess::Verify(_))
            || limits.contains(&ReadOnly)
        {
            ReadOnly
        } else if limits.contains(&Manual) {
            Manual
        } else {
            Workspace
        }
    }
}

impl RunService {
    pub(super) fn task_spec(&self, run: i64) -> RunResult<Option<TaskSpec>> {
        self.store
            .task_spec(run)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(RunError::invalid)
    }
}

impl ConversationPort {
    pub fn project_id(&self, owner: i64) -> RunResult<i64> {
        self.check(owner)?;
        self.runs
            .store
            .info(owner)?
            .project_id
            .ok_or_else(|| RunError::invalid("请从项目会话发起任务"))
    }

    pub fn project_index(&self, owner: i64) -> RunResult<Vec<Value>> {
        Ok(self
            .runs
            .store
            .task_plans(self.source, Some(self.project_id(owner)?))?)
    }

    pub fn pending_plans(&self) -> RunResult<Vec<Value>> {
        Ok(self.runs.store.task_plans(self.source, None)?)
    }

    pub fn load_plan(&self, owner: i64, key: &str) -> RunResult<(i64, String)> {
        Ok(self
            .runs
            .store
            .task_plan(self.source, owner, self.project_id(owner)?, key)?)
    }

    pub fn store_plan(
        &self,
        scope: &ProjectScope,
        key: &str,
        title: &str,
        body: &str,
        revision: i64,
        active: bool,
    ) -> RunResult<i64> {
        self.runs
            .store
            .save_plan(PlanWrite {
                source: self.source,
                key,
                owner: scope.owner,
                project: scope.project,
                title,
                body,
                revision,
                active,
            })?
            .ok_or_else(|| RunError::conflict("任务已变化，请刷新后再操作"))
    }

    fn spec(&self, scope: &ProjectScope, task: &TaskRequest<'_>) -> TaskSpec {
        TaskSpec {
            scope: scope.clone(),
            source: self.source.into(),
            plan: task.plan.into(),
            slot: task.slot.clone(),
            agent: task.agent,
            model: task.model.into(),
            access: task.access.clone(),
            inputs: task.inputs.clone(),
            references: task.references.clone(),
        }
    }

    pub fn check_task(&self, scope: &ProjectScope, task: &TaskRequest<'_>) -> RunResult<()> {
        self.spec(scope, task).check(&self.runs)
    }

    pub fn launch_task(
        &self,
        scope: &ProjectScope,
        task: TaskRequest<'_>,
    ) -> RunResult<DeliveryReceipt> {
        let spec = self.spec(scope, &task);
        let target = match task.chat {
            Some(conversation_id) => Target::Existing {
                conversation_id,
                agent_id: Some(task.agent),
            },
            None => Target::New {
                agent_id: task.agent,
                title: format!("项目任务 · {}", task.slot),
            },
        };
        self.runs
            .sessions(self.source, Some(scope.project))?
            .submit_bound(
                Delivery {
                    key: task.key.into(),
                    destination: Destination {
                        target,
                        action: Action::Run,
                        model_readable: false,
                    },
                    text: task.text,
                    on_finish: None,
                    supersede_key: None,
                    expires_at: None,
                },
                None,
                None,
                Some(&spec),
            )
    }

    pub fn task_result(&self, scope: &ProjectScope, key: &str, run: i64) -> RunResult<Value> {
        if self.project_id(scope.owner)? != scope.project {
            return Err(RunError::conflict("项目已更改"));
        }
        let mut result = self
            .runs
            .store
            .task_outcome(self.source, scope.owner, key, run)?;
        if matches!(
            result["state"].as_str(),
            Some("running" | "queued" | "stopping")
        ) {
            let progress = self.runs.progress(result["chat"].as_i64().unwrap())?;
            if let Some(turn) = progress["turns"]
                .as_array()
                .and_then(|list| list.iter().find(|t| t["id"] == run))
            {
                result["progress"] = json!({"partial":turn["partial"],"approval":turn["command"],
                    "waiting":turn["computer_waiting"],"note":turn["commentary"]});
            }
        }
        Ok(result)
    }

    pub fn cancel_task(&self, scope: &ProjectScope, key: &str, run: i64) -> RunResult<()> {
        let r = self.task_result(scope, key, run)?;
        if matches!(r["state"].as_str(), Some("running" | "queued")) {
            self.runs.cancel(r["chat"].as_i64().unwrap(), run)?;
        }
        Ok(())
    }

    pub fn decide_task(
        &self,
        scope: &ProjectScope,
        key: &str,
        run: i64,
        id: u64,
        allow: bool,
    ) -> RunResult<()> {
        let r = self.task_result(scope, key, run)?;
        self.runs
            .decide(r["chat"].as_i64().unwrap(), run, id, allow, "once")
    }
}
