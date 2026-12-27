//! 只持久化任务相对输入版本的增量。临时目录由宿主创建、回收，插件和模型都不能指定物理路径。
use super::*;
use crate::{
    cancellation::RunCancellation,
    workspace::{self, Delta},
};
use std::path::Path;

impl ProjectScope {
    pub(crate) fn materialize(
        &self,
        store: &SqliteStore,
        source: &str,
        plan: &str,
        inputs: &[i64],
        cancel: &RunCancellation,
    ) -> RunResult<WorkspaceBatch> {
        self.check(store)?;
        let mut batch = WorkspaceBatch::snapshot(&self.root, cancel).map_err(RunError::conflict)?;
        if batch.fingerprint() != self.version {
            return Err(RunError::conflict(
                "工作目录已变化，原有候选仍保留。请根据最新项目内容重新发起任务",
            ));
        }
        for &run in inputs {
            let data = store
                .task_deltas(source, self.owner, plan, run)
                .map_err(|_| RunError::conflict("上游尚未产生可用变更"))?;
            let changes: Vec<Delta> = serde_json::from_value(data).map_err(RunError::invalid)?;
            batch.merge_deltas(&changes).map_err(RunError::conflict)?;
        }
        Ok(batch)
    }
}

impl TaskSpec {
    pub(crate) fn collect(
        &self,
        store: &SqliteStore,
        run: i64,
        batch: &WorkspaceBatch,
        edits: Vec<workspace::Proposal>,
    ) -> RunResult<()> {
        self.check_grants(store)?;
        let mut deltas = Vec::new();
        for proposal in edits {
            let path = proposal.path.to_str().unwrap_or_default();
            if !self.access.permits_path(path) {
                return Err(RunError::conflict(format!("修改超出授权范围：{path}")));
            }
            let before = batch.base(Path::new(path));
            if before != proposal.content.as_deref() {
                deltas.push(Delta {
                    path: path.into(),
                    before: before.map(str::to_owned),
                    after: proposal.content,
                });
            }
        }
        if deltas.is_empty() {
            return Err(RunError::conflict(
                "本次开发没有产生文件变更，请检查分工或工具调用后返工",
            ));
        }
        store.task_changes(run, &json!(deltas))?;
        Ok(())
    }
}

impl ConversationPort {
    pub fn bind_project(
        &self,
        owner: i64,
        workspace: i64,
        lead: i64,
        permission: PermissionMode,
    ) -> RunResult<ProjectScope> {
        let project = self.project_id(owner)?;
        let store = &self.runs.store;
        if !store.tool_policy(lead)?.read_file {
            return Err(RunError::invalid("请先为主持人开启文件读取权限"));
        }
        let root = store
            .available_workspaces(Some(project))?
            .into_iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| RunError::conflict("工作目录未绑定到当前项目"))?
            .root;
        let batch = WorkspaceBatch::snapshot(&root, &RunCancellation::default())
            .map_err(RunError::invalid)?;
        let (files, bytes) = batch.coverage();
        let (skipped, examples) = batch.skipped();
        Ok(ProjectScope {
            owner,
            project,
            workspace,
            lead,
            root,
            version: batch.fingerprint(),
            files,
            bytes,
            skipped,
            examples,
            permission,
        })
    }

    fn candidate(
        &self,
        scope: &ProjectScope,
        plan: &str,
        inputs: &[i64],
    ) -> RunResult<(String, Vec<Delta>)> {
        let batch = scope.materialize(
            &self.runs.store,
            self.source,
            plan,
            inputs,
            &RunCancellation::default(),
        )?;
        Ok((batch.fingerprint(), batch.changes()))
    }

    pub fn prepare_candidate(
        &self,
        scope: &ProjectScope,
        plan: &str,
        inputs: &[i64],
    ) -> RunResult<(String, Vec<String>)> {
        let (version, changes) = self.candidate(scope, plan, inputs)?;
        self.runs
            .store
            .keep_candidate(self.source, scope.owner, plan, &version, &changes)?;
        Ok((version, changes.into_iter().map(|d| d.path).collect()))
    }

    pub fn candidate_changes(
        &self,
        scope: &ProjectScope,
        plan: &str,
        version: &str,
    ) -> RunResult<Value> {
        if self.project_id(scope.owner)? != scope.project {
            return Err(RunError::conflict("项目已变更"));
        }
        Ok(self
            .runs
            .store
            .candidate_changes(self.source, scope.owner, plan, version)?)
    }

    /// 确认只对应一个不可变候选，服务端从实际成功的运行重建它。提交修订号失败也由文件事务回滚。
    pub fn apply_candidate<T>(
        &self,
        scope: &ProjectScope,
        plan: &str,
        inputs: &[i64],
        version: &str,
        save: impl FnOnce() -> RunResult<T>,
    ) -> RunResult<T> {
        let (actual, changes) = self.candidate(scope, plan, inputs)?;
        if actual != version || changes.is_empty() {
            return Err(RunError::conflict("确认的版本已变化或没有可写回的文件"));
        }
        let check = || -> Result<(), String> {
            for &run in inputs {
                let spec = self
                    .runs
                    .task_spec(run)
                    .map_err(|e| e.to_string())?
                    .ok_or("找不到执行记录")?;
                if !matches!(spec.access, TaskAccess::Edit(_))
                    || spec.scope.owner != scope.owner
                    || spec.plan != plan
                    || spec.source != self.source
                    || spec.scope.version != scope.version
                {
                    return Err("候选版本或提交者已变更".into());
                }
                spec.check(&self.runs).map_err(|e| e.to_string())?;
            }
            Ok(())
        };
        workspace::apply_changes(
            &scope.root,
            &changes,
            &RunCancellation::default(),
            check,
            || save().map_err(|e| e.to_string()),
        )
        .map_err(RunError::conflict)
    }
}
