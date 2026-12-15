//! 已审查的副本只有在运行服务提交历史时才可写回。再次核对写入方、目录和授权。
use crate::steps::StepLog;
use crate::{store::SqliteStore, tools, workspace};
pub(super) struct Pending {
    pub(super) batches: std::collections::BTreeMap<i64, workspace::WorkspaceBatch>,
    pub(super) writers: std::collections::BTreeSet<i64>,
    pub(super) roles: Vec<crate::agent::Temporary>,
}

impl Pending {
    /// 仅用于收起不再需要的工具，不能替代独立审查、取证或主助手的明确裁决。
    pub(super) fn inspected(&self, tools: &tools::TurnTools) -> bool {
        self.batches.iter().all(|(space, batch)| {
            batch.changed_paths().all(|path| {
                let name = path.to_string_lossy();
                if self.batches.len() > 1 {
                    tools.inspected(&format!("repo-{space}/{name}"))
                } else {
                    tools.inspected(&name)
                }
            })
        })
    }
}

pub(crate) struct Publication {
    pub(super) pending: Pending,
    pub(super) tools: tools::TurnTools,
}

impl Publication {
    pub(crate) fn commit<T>(
        &self,
        store: &SqliteStore,
        agent: i64,
        run: i64,
        cancel: &crate::cancellation::RunCancellation,
        save: impl FnOnce(&[workspace::Delta], bool) -> Result<T, String>,
    ) -> Result<T, String> {
        let batches = &self.pending.batches;
        let check = || {
            self.tools
                .allow_publish(&self.pending.writers, &self.pending.roles)?;
            let project = self.tools.project.ok_or("缺少项目")?;
            let workspaces = store
                .project_workspaces(project)
                .map_err(|e| e.to_string())?;
            if batches
                .iter()
                .any(|(id, b)| !workspaces.iter().any(|w| w.id == *id && w.root == b.root()))
            {
                return Err("项目工作目录已变更，未发布".into());
            }
            Ok(())
        };
        let files = batches
            .iter()
            .flat_map(|(id, b)| b.changes().into_iter().map(move |d| (*id, b.root(), d)))
            .collect::<Vec<_>>();
        let changes = files
            .iter()
            .map(|(id, _, delta)| {
                let mut d = delta.clone();
                if self.tools.workspace.map(|w| w.1) != Some(*id) {
                    d.path = format!("/workspace/{id}/{}", d.path)
                }
                d
            })
            .collect::<Vec<_>>();
        let targets = files
            .iter()
            .map(|(_, root, d)| (*root, d))
            .collect::<Vec<_>>();
        if self.tools.preferences.preview_only {
            check()?;
            return save(&changes, true);
        }
        let step = store
            .begin_step(
                run,
                agent,
                crate::store::StepKind::Merge,
                "publish_files",
                None,
                self.tools.workspace_root.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        let result = workspace::apply_workspaces(&targets, cancel, check, || save(&changes, false));
        let (status, note) = match &result {
            Ok(_) => (
                "completed",
                format!("已通过审查并写回 {} 个文件", changes.len()),
            ),
            Err(e) => ("failed", e.clone()),
        };
        if let Err(e) = store.update_step(step, status, Some(&note)) {
            eprintln!("无法更新合并记录 {e}");
        }
        result
    }
}
