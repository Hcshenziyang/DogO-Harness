//! 独立执行者只在新建的完整副本中运行命令。副本从授权基准和本执行者的文件日志构造，
//! 命令结束即销毁，绝不以扫描命令产物的方式产生待合并变更。
use super::{Isolation, PermissionMode, TurnTools};
use crate::{tools::workspace_source, workspace};
use std::{fs, io::Write, path::Path, sync::Arc};

pub(in crate::tools) struct CommandTarget {
    pub agent: i64,
    pub workspace: String,
}

impl TurnTools {
    /// 只有显式分配命令的讨论分工调用此方法。重新绑定工作区会丢弃此前的分配。
    pub(crate) fn enable_isolated_commands(&mut self, agent: i64, workspace: &str) {
        if !self.real_workspace()
            && self.permissions.limit == Some(PermissionMode::Workspace)
            && let Some(overlay) = &mut self.isolation
        {
            overlay.command = Some(Arc::new(CommandTarget {
                agent,
                workspace: workspace.into(),
            }));
        }
    }

    pub(in crate::tools) fn command_target(&self) -> Option<&Arc<CommandTarget>> {
        self.isolation.as_ref()?.command.as_ref()
    }
}

impl CommandTarget {
    pub fn description(&self) -> String {
        format!(
            "独立执行者 #{} · 工作区 {} 的一次性沙箱 · 禁止联网，命令改动全部丢弃",
            self.agent, self.workspace
        )
    }

    /// 验证分工仍在当前讨论内。仅比较数字 ID 不足以区分改派前后的同名工作区。
    pub fn active(self: &Arc<Self>, tools: &TurnTools, run: i64) -> bool {
        tools
            .command_target()
            .is_some_and(|target| Arc::ptr_eq(target, self))
            && !tools.real_workspace()
            && tools
                .workspace
                .as_ref()
                .is_some_and(|space| tools.can_read_workspace(space))
            && tools.permission_mode() == Some(PermissionMode::Workspace)
            && tools
                .store
                .discussion_agent_running(run, self.agent)
                .unwrap_or(false)
            && tools
                .store
                .supervisor_state(run)
                .ok()
                .flatten()
                .is_some_and(|state| {
                    serde_json::from_value::<Option<PermissionMode>>(
                        state["state"]["limit"].clone(),
                    )
                    .is_ok_and(|limit| limit.is_none_or(|m| m >= PermissionMode::Workspace))
                })
    }
}

impl TurnTools {
    pub(in crate::tools) fn command_copy(&self) -> Result<Isolation, String> {
        let overlay = self.isolation.as_ref().ok_or("缺少独立工作区")?;
        let allowed = |path: &str| {
            !self.superseded()
                && workspace_source::in_scope(&overlay.command_paths, path)
                && self.snapshot_path_allowed(path)
        };
        // 与创建工作区使用同一采集器，拒绝链接、超限文件和未经允许的路径。
        let mut files = workspace_source::command_files(&overlay.original, &self.cancel, allowed)?;
        let mut journal = overlay.log.lock().unwrap();
        // 读取副本中的任意文件都可能影响验证结论，记录整个可见基准的依赖。
        let versions = files
            .iter()
            .map(|(path, body)| {
                (
                    path.clone(),
                    ring::digest::digest(&ring::digest::SHA256, body.as_bytes()),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        if journal.versions.iter().any(|(path, version)| {
            versions
                .get(path)
                .is_none_or(|actual| actual.as_ref() != version.as_ref())
        }) {
            return Err("独立工作区的已读文件已变化，请重新核对".into());
        }
        for (path, delta) in &journal.files {
            if !allowed(path) || files.get(path) != delta.before.as_ref() {
                return Err("暂存路径超出授权范围或基准已变化，未执行命令".into());
            }
            let body = delta.after.as_ref().ok_or("不支持已删除的暂存文件")?;
            files.insert(path.clone(), body.clone());
        }
        let copy = Isolation::new().map_err(|_| "无法创建命令副本")?;
        for (path, body) in files {
            if self.cancel.is_cancelled()
                || !allowed(&path)
                || !workspace::normalized_file(&path).is_ok_and(|name| name == path)
            {
                return Err("无法完整构建授权范围内的命令副本".into());
            }
            let destination = Path::new(&copy.root).join(&path);
            fs::create_dir_all(destination.parent().ok_or("文件路径无效")?)
                .and_then(|_| fs::File::create_new(destination))
                .and_then(|mut file| file.write_all(body.as_bytes()))
                .map_err(|_| "无法完整写入命令副本")?;
        }
        journal.versions.extend(versions);
        journal.read_context = true;
        Ok(copy)
    }
}
