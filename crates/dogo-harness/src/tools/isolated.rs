//! 每条并行分工使用稀疏副本。只有已通过工具路由、参数、实时授权和审批的读取
//! 才从原目录复制文本。合并依据是工具写入时的内存日志，不扫描或信任临时目录。
use super::{PermissionMode, RunCancellation, ToolSnapshot, TurnTools, router::Binding};
use crate::workspace::{self, ChangeSet, Delta, FileAccess};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    path::Path,
    sync::{Arc, Mutex},
};
mod commands;
pub(super) use commands::CommandTarget;

pub(crate) struct Isolation {
    pub root: String,
    log: Arc<Mutex<Journal>>,
    source: Option<String>,
    project_origin: Option<workspace::Workspace>,
    command_paths: Vec<String>,
}

#[derive(Clone)]
pub(super) struct Overlay {
    original: String,
    log: Arc<Mutex<Journal>>,
    command_paths: Vec<String>,
    command: Option<Arc<CommandTarget>>,
}

#[derive(Default)]
struct Journal {
    files: BTreeMap<String, Delta>,
    versions: BTreeMap<String, ring::digest::Digest>,
    queries: Vec<Query>,
    read_context: bool,
}

struct Query {
    path: String,
    query: String,
    files_only: bool,
    result: Value,
}

impl Query {
    // 兄弟分工能使已有命中消失，也可能让原先无结果的查询新增命中。
    // 目录或字节预算已截断时，只要改动在范围内就不能据此发布。
    fn affected(&self, delta: &Delta, paths: &mut workspace::PathIndex<'_>) -> bool {
        let base = Path::new(&self.path)
            .strip_prefix(".")
            .unwrap_or(Path::new(&self.path));
        let path = Path::new(&delta.path);
        let mut components = path.components();
        let count = base.components().count();
        let prefix: std::path::PathBuf = components.by_ref().take(count).collect();
        if prefix.components().count() != count || !paths.overlaps(base, &prefix) {
            return false;
        }
        if self.files_only {
            return delta.before.is_some() != delta.after.is_some()
                && (self.result["truncated"] == true
                    || Path::new(&self.path)
                        .join(components.as_path())
                        .to_string_lossy()
                        .contains(&self.query));
        }
        self.result["truncated"] == true
            || [delta.before.as_deref(), delta.after.as_deref()]
                .into_iter()
                .flatten()
                .any(|body| body.contains(&self.query))
    }
}

impl Isolation {
    pub(crate) fn new() -> io::Result<Self> {
        let dir = std::env::temp_dir()
            .canonicalize()?
            .join(format!("dogo-branch-{}", uuid::Uuid::new_v4()));
        let root = dir
            .to_str()
            .ok_or_else(|| io::Error::other("临时目录路径不是 UTF-8"))?
            .to_owned();
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        Ok(Self {
            root,
            log: Default::default(),
            source: None,
            project_origin: None,
            command_paths: vec![],
        })
    }

    /// 只切换文件工具的读取视图。授权、审批及策略始终使用真实项目身份。
    pub(crate) fn from_source_paths(source: &str, paths: Vec<String>) -> io::Result<Self> {
        let mut copy = Self::new()?;
        copy.source = Some(source.to_owned());
        copy.command_paths = paths;
        Ok(copy)
    }

    /// 已绑定目录提供授权身份，具名工作区仍可另有独立的读取副本。
    pub(crate) fn with_origin(mut self, origin: Option<workspace::Workspace>) -> Self {
        self.project_origin = origin;
        self
    }

    pub(crate) fn bind(&self, worker: &mut TurnTools) {
        if let Some(origin) = &self.project_origin {
            worker.workspace = Some(origin.clone());
        }
        let Some(space) = worker.workspace.as_ref() else {
            return;
        };
        let log = self.log.clone();
        worker.isolation = Some(Overlay {
            original: self.source.clone().unwrap_or_else(|| space.root.clone()),
            log: log.clone(),
            command_paths: self.command_paths.clone(),
            command: None,
        });
        worker.files = Arc::new(FileAccess::tracked(move |changes| {
            let ChangeSet::Direct(delta) = changes else {
                return Err("隔离工作区不允许移动或删除".into());
            };
            let mut journal = log.lock().unwrap();
            if delta.after.as_ref().is_none_or(|s| s.len() > 65536) {
                return Err("隔离修改仅限 64 KiB 以内的文本".into());
            }
            if let Some(prior) = journal.files.get_mut(&delta.path) {
                if prior.after != delta.before {
                    return Err("隔离文件版本冲突".into());
                }
                prior.after.clone_from(&delta.after);
            } else if delta.before.is_none() {
                journal.files.insert(delta.path.clone(), delta.clone());
            } else {
                return Err("隔离文件缺少原始版本".into());
            }
            Ok(())
        }));
    }

    pub(crate) fn modifications(&self) -> Vec<Delta> {
        self.log
            .lock()
            .unwrap()
            .files
            .values()
            .filter(|d| d.before != d.after)
            .cloned()
            .collect()
    }

    pub(crate) fn observed_workspace(&self) -> bool {
        let log = self.log.lock().unwrap();
        log.read_context
            || !log.files.is_empty()
            || !log.versions.is_empty()
            || !log.queries.is_empty()
    }

    pub(crate) fn track_read_context(&self) {
        self.log.lock().unwrap().read_context = true;
    }

    /// 只向调度侧提供相对路径和查询变化数量，不发送文件正文或检索内容。
    pub(crate) fn drift(&self, root: &str, cancel: &RunCancellation) -> Value {
        let log = self.log.lock().unwrap();
        let paths: Vec<_> = log
            .versions
            .iter()
            .filter(|(path, digest)| {
                !workspace::file_version(root, path).is_ok_and(|v| v.as_ref() == digest.as_ref())
            })
            .map(|(path, _)| path)
            .take(16)
            .collect();
        let queries = log
            .queries
            .iter()
            .filter(|q| {
                !workspace::search(root, &q.path, &q.query, q.files_only, cancel)
                    .is_ok_and(|v| v == q.result)
            })
            .count();
        serde_json::json!({"paths":paths,"queries":queries,"changed":!paths.is_empty() || queries>0})
    }

    /// 将暂存分工的读取依赖与目标工作区复核。写集合由发布事务单独核对基准版本。
    pub(crate) fn dependencies_match(
        &self,
        root: &str,
        changes: &BTreeMap<String, Delta>,
        upstream: bool,
        cancel: &RunCancellation,
    ) -> bool {
        let log = self.log.lock().unwrap();
        log.versions.iter().all(|(path, expected)| {
            changes.contains_key(path)
                || workspace::file_version(root, path)
                    .is_ok_and(|d| d.as_ref() == expected.as_ref())
        }) && log.files.values().all(|d| {
            // 依赖上游已修改的文件时，目标必须包含该版本或本批将其一并发布。
            let expected = if upstream { &d.after } else { &d.before };
            changes.contains_key(&d.path)
                || match (workspace::read(root, &d.path), expected) {
                    (Ok(s), Some(expected)) => s == *expected,
                    (Err(e), None) => e.kind() == io::ErrorKind::NotFound,
                    _ => false,
                }
        }) && log.queries.iter().all(|q| {
            workspace::search(root, &q.path, &q.query, q.files_only, cancel)
                .is_ok_and(|v| v == q.result)
        })
    }

    /// 重新读取实际输入并检查依赖，不使用独立执行者自行声称的版本。
    pub(crate) fn current(
        &self,
        root: &str,
        published: bool,
        cancel: &RunCancellation,
        authorize: impl FnOnce() -> bool,
    ) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        let journal = self.log.lock().unwrap();
        // 未观察工作区的分工没有文件读取依赖，也无需读取授权。
        if !journal.read_context
            && journal.versions.is_empty()
            && journal.files.is_empty()
            && journal.queries.is_empty()
        {
            return true;
        }
        if !authorize() {
            return false;
        }
        journal.versions.iter().all(|(path, expected)| {
            !cancel.is_cancelled()
                && workspace::file_version(root, path)
                    .is_ok_and(|actual| actual.as_ref() == expected.as_ref())
        }) && journal.files.values().all(|d| {
            let expected = if published { &d.after } else { &d.before };
            match (workspace::read(root, &d.path), expected) {
                (Ok(body), Some(value)) => body == *value,
                (Err(e), None) => e.kind() == io::ErrorKind::NotFound,
                _ => false,
            }
        }) && journal.queries.iter().all(|q| {
            workspace::search(root, &q.path, &q.query, q.files_only, cancel)
                .is_ok_and(|v| v == q.result)
        })
    }

    pub(crate) fn affected(
        &self,
        owner: usize,
        writes: &BTreeMap<workspace::PathId, (usize, &Delta)>,
        paths: &mut workspace::PathIndex<'_>,
    ) -> bool {
        let journal = self.log.lock().unwrap();
        journal
            .files
            .keys()
            .chain(journal.versions.keys())
            .any(|path| {
                paths
                    .id(Path::new(path))
                    .is_none_or(|id| writes.get(&id).is_some_and(|(writer, _)| *writer != owner))
            })
            || journal.queries.iter().any(|q| {
                writes
                    .values()
                    .any(|(writer, delta)| *writer != owner && q.affected(delta, paths))
            })
    }
}

impl Drop for Isolation {
    fn drop(&mut self) {
        // 只清理由本次成功创建的随机私有目录。std 不跟随目录内的符号链接。
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Overlay {
    pub(super) fn read_only(
        &self,
        path: &str,
        start: Option<usize>,
        end: Option<usize>,
    ) -> io::Result<String> {
        let (part, version, _) = workspace::read_passage(&self.original, path, start, end)?;
        let key = workspace::normalized_file(path)?;
        let mut journal = self.log.lock().unwrap();
        let first = journal.versions.entry(key).or_insert(version);
        if first.as_ref() != version.as_ref() {
            return Err(io::Error::other("分段读取期间文件已变化，请重新核实"));
        }
        Ok(part)
    }

    pub(super) fn checkout(&self, root: &str, path: &str) -> io::Result<()> {
        let key = workspace::normalized_file(path)?;
        let path = key.as_str();
        let mut log = self.log.lock().unwrap();
        if log.files.contains_key(path) {
            return Ok(());
        }
        let before = workspace::read(&self.original, path)?;
        // 不在 worker.files 中记录这次复制，原始的分段读取仍然不能授权整文件替换。
        FileAccess::default().write(root, path, &before, &RunCancellation::default())?;
        log.files.insert(
            path.to_owned(),
            Delta {
                path: path.to_owned(),
                before: Some(before.clone()),
                after: Some(before),
            },
        );
        Ok(())
    }

    pub(super) fn search(
        &self,
        path: &str,
        query: &str,
        files_only: bool,
        cancel: &RunCancellation,
    ) -> io::Result<Value> {
        let result = workspace::search(&self.original, path, query, files_only, cancel)?;
        self.log.lock().unwrap().queries.push(Query {
            path: path.to_owned(),
            query: query.to_owned(),
            files_only,
            result: result.clone(),
        });
        Ok(result)
    }
}

impl ToolSnapshot {
    pub(crate) fn isolate(&mut self, root: &str) {
        if let Some(source) = &mut self.read_root {
            root.clone_into(source);
        }
        if let Some(destination) = &mut self.write_root {
            root.clone_into(destination);
        }
        // 命令的目标是具名工作区的一次性副本，不能使用宿主或稀疏的读写目录。
        self.command_root = self
            .command_target
            .as_ref()
            .map(|target| target.workspace.clone());
        self.workspace_trust = false;
        self.background = false;
        self.computer_use = false;
        // 核对真实来源，任何同名远端工具都不能进入临时分工。
        let mut definitions = self.definitions();
        definitions.retain(|v| {
            let name = v["name"].as_str().unwrap_or_default();
            match self.router.get(name) {
                Some(Binding::Image(_)) => true,
                Some(Binding::Builtin(_)) => {
                    (name == super::RUN_COMMAND && self.can_run_command())
                        || matches!(
                            name,
                            "read_file" | "write_file" | "edit_file" | "edit_range" | "load_skill"
                        )
                        || (name == "git_query"
                            && self.git_workspace.is_some()
                            && self.mode == Some(PermissionMode::ReadOnly))
                        || (matches!(name, "search_files" | "web_search")
                            && self.mode == Some(PermissionMode::ReadOnly))
                }
                _ => false,
            }
        });
        self.restrict_to(&definitions);
    }
}

impl TurnTools {
    /// 一次读取本项目的实际授权集合。目录枚举会在耗时的 Git 查询后复核整个集合。
    pub(crate) fn readable_workspaces(&self) -> Option<(i64, Vec<workspace::Workspace>)> {
        let policy = self.policy_at(self.permission_mode()).ok()?;
        if !policy.read_file {
            return None;
        }
        Some((
            policy.revision,
            self.store.available_workspaces(self.project).ok()?,
        ))
    }

    /// 项目目录必须已由用户绑定。模型只能引用该身份，不能提交新根目录或自动绑定旁边的工作树。
    pub(crate) fn can_read_workspace(&self, space: &workspace::Workspace) -> bool {
        self.readable_workspaces()
            .is_some_and(|(_, spaces)| spaces.contains(space))
            && workspace::document_directory(&space.root, "").is_ok()
    }
    pub(super) fn track_git_read(&self) {
        if let Some(overlay) = &self.isolation {
            overlay.log.lock().unwrap().read_context = true;
        }
    }
    pub(super) fn real_workspace(&self) -> bool {
        self.workspace.as_ref().is_some_and(|workspace| {
            self.isolation
                .as_ref()
                .is_none_or(|view| view.original == workspace.root)
        })
    }

    pub(crate) fn snapshot_path_allowed(&self, path: &str) -> bool {
        self.path_allowed_at(self.workspace.as_ref().map(|w| w.id), path)
    }

    pub(crate) fn path_allowed_at(&self, workspace: Option<i64>, path: &str) -> bool {
        self.policy
            .decide(
                crate::config::ToolSource::Builtin,
                "read_file",
                self.agent_id,
                workspace,
                &serde_json::json!({"path":path}),
            )
            .action
            == crate::config::Action::Allow
    }
    pub(crate) fn authorize_observation(&self) -> bool {
        self.workspace.is_none()
            || (self.attached().unwrap_or(false)
                && self
                    .policy_at(self.permission_mode())
                    .is_ok_and(|p| p.read_file))
    }

    /// 隔离阶段审批对应原工作区及原参数。再次降权时不能用此前的自动授权发布。
    pub(crate) fn authorize_merge(&self, requested: PermissionMode) -> Result<(), String> {
        let mode = self.permission_mode().ok_or("主任务授权已失效")?;
        let policy = self.policy_at(Some(mode)).map_err(|e| e.to_string())?;
        if !self.attached().map_err(|e| e.to_string())?
            || self.superseded()
            || self.cancel.is_cancelled()
            || mode < requested
            || !policy.write_file
            || !policy.read_file
            || requested == PermissionMode::ReadOnly
        {
            return Err("隔离变更合并前授权已变化".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn search_dependencies_distinguish_content_scope_and_file_names() {
        let base = Isolation::new().unwrap();
        let mut paths = workspace::PathIndex::new(&base.root, |_| false);
        let mut query = Query {
            path: "./src".into(),
            query: "keep".into(),
            files_only: false,
            result: json!({"matches":[],"truncated":false}),
        };
        let mut change = Delta {
            path: "src/keep.md".into(),
            before: Some("text".into()),
            after: Some("keep".into()),
        };
        assert!(query.affected(&change, &mut paths));
        query.path = "src2".into();
        assert!(!query.affected(&change, &mut paths));
        query.path = "src".into();
        query.files_only = true;
        assert!(!query.affected(&change, &mut paths));
        change.before = None;
        assert!(query.affected(&change, &mut paths));
        query.query = "unrelated".into();
        assert!(!query.affected(&change, &mut paths));
        query.result["truncated"] = true.into();
        assert!(query.affected(&change, &mut paths));
    }

    #[test]
    fn large_read_uses_one_consistent_version_and_no_copy() {
        let base = Isolation::new().unwrap();
        let path = Path::new(&base.root).join("large");
        let source = format!("header\n{}\nlast", "a".repeat(100_000));
        fs::write(&path, &source).unwrap();
        let isolated = Isolation::new().unwrap();
        let overlay = Overlay {
            original: base.root.clone(),
            log: isolated.log.clone(),
            command_paths: vec![],
            command: None,
        };
        assert_eq!(
            overlay.read_only("large", Some(3), Some(3)).unwrap(),
            "last"
        );
        assert!(overlay.read_only("large", None, None).is_err());
        assert!(isolated.current(&base.root, false, &RunCancellation::default(), || true));
        assert_eq!(fs::read_dir(&isolated.root).unwrap().count(), 0);
        fs::write(&path, source.replace("header", "updated")).unwrap();
        assert!(overlay.read_only("large", Some(3), Some(3)).is_err());
        assert!(!isolated.current(&base.root, false, &RunCancellation::default(), || true));
        assert!(isolated.modifications().is_empty());
    }
}
