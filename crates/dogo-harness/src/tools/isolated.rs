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

pub(crate) struct Isolation {
    pub root: String,
    log: Arc<Mutex<Journal>>,
}

#[derive(Clone)]
pub(super) struct Overlay {
    original: String,
    log: Arc<Mutex<Journal>>,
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
        })
    }

    pub(crate) fn bind(&self, worker: &mut TurnTools) {
        let Some(space) = worker.workspace.as_ref() else {
            return;
        };
        let log = self.log.clone();
        worker.isolation = Some(Overlay {
            original: space.root.clone(),
            log: log.clone(),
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

    pub(crate) fn track_read_context(&self) {
        self.log.lock().unwrap().read_context = true;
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
        self.command_root = None;
        self.background = false;
        self.computer_use = false;
        // 核对真实来源，任何同名远端工具都不能进入临时分工。
        let mut definitions = self.definitions();
        definitions.retain(|v| {
            let name = v["name"].as_str().unwrap_or_default();
            match self.router.get(name) {
                Some(Binding::Image(_)) => true,
                Some(Binding::Builtin(_)) => {
                    matches!(
                        name,
                        "read_file" | "write_file" | "edit_file" | "edit_range" | "load_skill"
                    ) || (name == "search_files" && self.mode == Some(PermissionMode::ReadOnly))
                }
                _ => false,
            }
        });
        self.restrict_to(&definitions);
    }
}

impl TurnTools {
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
