//! Per-task source snapshots. No checkout, links, shell hooks or changes to Git metadata.
use super::*;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
    sync::Arc,
};

const MAX_TOTAL: usize = 64 * 1024 * 1024;
const MAX_ENTRIES: usize = 20000;
type Tree = BTreeMap<PathBuf, Arc<str>>;

#[derive(Clone, Serialize)]
pub(crate) struct Proposal {
    pub path: PathBuf,
    pub content: String,
}

impl FileAccess {
    pub(in crate::tools) fn proposals(&self, root: &str) -> io::Result<Vec<Proposal>> {
        let mut bytes = 0;
        self.written
            .lock()
            .unwrap()
            .iter()
            .map(|path| {
                let (dir, name) = parent(
                    root,
                    path.to_str()
                        .ok_or_else(|| io::Error::other("文件名不是 UTF-8"))?,
                )?;
                let content = text(&dir, name, MAX_SOURCE)?;
                bytes += content.len();
                if bytes > MAX_TOTAL {
                    return Err(io::Error::other("单个子任务修改超过 64 MiB"));
                }
                Ok(Proposal {
                    path: path.clone(),
                    content,
                })
            })
            .collect()
    }
}

struct Scratch(PathBuf);
impl Scratch {
    fn create() -> io::Result<Self> {
        let path = std::env::temp_dir()
            .canonicalize()?
            .join(format!("dogo-parallel-{}", uuid::Uuid::new_v4()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) struct WorkspaceBatch {
    root: String,
    scratch: Scratch,
    dirs: Vec<PathBuf>,
    original: Tree,
    current: Tree,
    touched: BTreeSet<PathBuf>,
}

fn excluded(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | "node_modules"
            | "target"
            | "dist"
            | "build"
            | ".build"
            | ".venv"
            | "__pycache__"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".netrc"
            | ".npmrc"
            | "dogo.app"
            | "id_rsa"
            | "id_ed25519"
    ) || name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("dogo-parallel-")
}

fn checked(cancel: &RunCancellation) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(ErrorKind::Interrupted, "已取消协作"))
    } else {
        Ok(())
    }
}

impl WorkspaceBatch {
    pub(crate) fn snapshot(root: &str, cancel: &RunCancellation) -> io::Result<Self> {
        let mut pending = vec![(open_root(Path::new(root))?, PathBuf::new())];
        let mut original = Tree::new();
        let mut dirs = Vec::new();
        let mut remaining = MAX_TOTAL;
        let mut entries = MAX_ENTRIES;
        while let Some((dir, prefix)) = pending.pop() {
            for entry in dir.entries()? {
                checked(cancel)?;
                let entry = entry?;
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if excluded(&name) {
                    continue;
                }
                entries = entries
                    .checked_sub(1)
                    .ok_or_else(|| io::Error::other("协作快照超过 20000 项，请选择更具体的目录"))?;
                let path = prefix.join(&name);
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    if path.components().count() > 64 {
                        return Err(io::Error::other("协作目录层级过深"));
                    }
                    pending.push((dir.open_dir_nofollow(&name)?, path.clone()));
                    dirs.push(path);
                } else if kind.is_file() {
                    let meta = dir.symlink_metadata(&name)?;
                    if meta.nlink() != 1 || meta.len() > MAX_SOURCE as u64 {
                        continue;
                    }
                    let Ok(content) = text(&dir, OsStr::new(&name), MAX_SOURCE) else {
                        continue;
                    };
                    remaining = remaining.checked_sub(content.len()).ok_or_else(|| {
                        io::Error::other("协作快照超过 64 MiB，请选择更具体的目录")
                    })?;
                    original.insert(path, Arc::from(content));
                }
            }
        }
        Ok(Self {
            root: root.into(),
            scratch: Scratch::create()?,
            dirs,
            current: original.clone(),
            original,
            touched: Default::default(),
        })
    }

    pub(crate) fn checkout(&self, ordinal: usize, cancel: &RunCancellation) -> io::Result<String> {
        let work = self.scratch.0.join(format!("task-{ordinal}"));
        fs::create_dir(&work)?;
        for dir in &self.dirs {
            checked(cancel)?;
            fs::create_dir(work.join(dir))?;
        }
        for (path, body) in &self.current {
            checked(cancel)?;
            fs::File::create_new(work.join(path))?.write_all(body.as_bytes())?;
        }
        work.into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("临时目录路径不是 UTF-8"))
    }

    /// All siblings see exactly the same base. Only update the in-memory tree after
    /// every proposal has merged successfully.
    pub(crate) fn combine<'a>(
        &mut self,
        edits: impl Iterator<Item = &'a Proposal>,
    ) -> Result<Vec<String>, String> {
        let mut next = Tree::new();
        let mut by_file: BTreeMap<&PathBuf, Vec<&str>> = BTreeMap::new();
        let mut conflicts = Vec::new();
        for edit in edits {
            let path = &edit.path;
            let base = self.current.get(path).map(AsRef::as_ref);
            if base == Some(edit.content.as_str()) {
                continue;
            }
            if path
                .components()
                .any(|c| !matches!(c,Component::Normal(n) if !excluded(&n.to_string_lossy())))
            {
                return Err(format!("协作不允许写入 {}", path.display()));
            }
            let versions = by_file.entry(path).or_default();
            if !versions.contains(&edit.content.as_str()) {
                versions.push(&edit.content);
            }
        }
        for (path, versions) in by_file {
            let merged = match versions.as_slice() {
                [only] => Some(only.to_string()),
                _ => self
                    .base(path)
                    .and_then(|base| merge_text(&self.scratch.0, base, &versions)),
            };
            if let Some(content) = merged.filter(|s| s.len() <= MAX_SOURCE) {
                next.insert(path.clone(), Arc::from(content));
            } else {
                conflicts.push(path.display().to_string());
            }
        }
        if !conflicts.is_empty() {
            return Err(format!(
                "合并冲突：{}。请在执行记录中核对各任务版本，原目录未修改",
                conflicts.into_iter().collect::<Vec<_>>().join("、")
            ));
        }
        let files = next.keys().map(|p| p.display().to_string()).collect();
        self.touched.extend(next.keys().cloned());
        self.current.extend(next);
        Ok(files)
    }

    pub(crate) fn base(&self, path: &Path) -> Option<&str> {
        self.current.get(path).map(AsRef::as_ref)
    }

    pub(crate) fn publish(
        &self,
        cancel: &RunCancellation,
        authorize: impl Fn() -> Result<(), String>,
    ) -> Result<Vec<String>, String> {
        let paths: Vec<_> = self
            .touched
            .iter()
            .filter(|path| self.current.get(*path) != self.original.get(*path))
            .collect();
        if paths.is_empty() {
            return Ok(vec![]);
        }
        authorize()?;
        let _guard = WRITES.lock().unwrap();
        let prepare = |path: &PathBuf| -> io::Result<Target> {
            let (dir, name) = parent(&self.root, path.to_str().unwrap())?;
            let base = self.original.get(path).cloned();
            let next = self.current[path].clone();
            let name = name.to_os_string();
            let mode = if base.is_some() {
                Some(open_regular(&dir, &name, true)?.1.permissions())
            } else {
                None
            };
            let target = Target {
                dir,
                name,
                base,
                next,
                mode,
                path: path.clone(),
            };
            target.verify(target.base.as_deref())?;
            Ok(target)
        };
        let targets = paths
            .iter()
            .map(|path| {
                prepare(path)
                    .map_err(|e| format!("合并中止，原目录未修改 · {} · {e}", path.display()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let staged = targets
            .iter()
            .map(|target| target.stage(&target.next))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?;
        authorize()?;
        cancel
            .commit_write(|| {
                for (index, (target, file)) in targets.iter().zip(staged).enumerate() {
                    if let Err(failure) = target
                        .verify(target.base.as_deref())
                        .and_then(|_| file.replace(&target.name))
                    {
                        let mut rollback_failed = Vec::new();
                        for written in targets[..index].iter().rev() {
                            if written.rollback().is_err() {
                                rollback_failed.push(written.path.display().to_string())
                            }
                        }
                        return Err(io::Error::other(if rollback_failed.is_empty() {
                            format!(
                                "合并中止，已撤回本批写入 · {} · {failure}",
                                target.path.display()
                            )
                        } else {
                            format!(
                                "合并中止，以下文件需人工复核：{}",
                                rollback_failed.join("、")
                            )
                        }));
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(paths
            .iter()
            .map(|path| path.display().to_string())
            .collect())
    }
}

struct Target {
    dir: Dir,
    name: std::ffi::OsString,
    path: PathBuf,
    base: Option<Arc<str>>,
    next: Arc<str>,
    mode: Option<cap_std::fs::Permissions>,
}

impl Target {
    fn verify(&self, expected: Option<&str>) -> io::Result<()> {
        match expected {
            Some(value) if text(&self.dir, &self.name, MAX_SOURCE)? == value => Ok(()),
            None if self
                .dir
                .symlink_metadata(&self.name)
                .is_err_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                Ok(())
            }
            _ => Err(io::Error::other(
                "原文件已变化或目标已存在，请先核对外部修改",
            )),
        }
    }

    fn stage(&self, body: &str) -> io::Result<TempFile<'_>> {
        let mut file = TempFile::new(&self.dir)?;
        if let Some(mode) = &self.mode {
            #[cfg(unix)]
            {
                use cap_std::fs::{Permissions, PermissionsExt};
                file.as_file()
                    .set_permissions(Permissions::from_mode(mode.mode() & 0o777))?;
            }
            #[cfg(not(unix))]
            file.as_file().set_permissions(mode.clone())?;
        }
        file.write_all(body.as_bytes())?;
        Ok(file)
    }

    fn rollback(&self) -> io::Result<()> {
        self.verify(Some(&self.next))?;
        match &self.base {
            Some(body) => self.stage(body)?.replace(&self.name),
            None => self.dir.remove_file(&self.name),
        }
    }
}

/// Compute all non-overlapping replacements against the *same* base first.
/// Folding A and C before B can otherwise turn them into one range containing B.
fn merge_text(scratch: &Path, base: &str, versions: &[&str]) -> Option<String> {
    let lines: Vec<_> = base.split_inclusive('\n').collect();
    let mut changes = Vec::new();
    for body in versions {
        let target: Vec<_> = body.split_inclusive('\n').collect();
        let first = lines
            .iter()
            .zip(&target)
            .take_while(|(a, b)| a == b)
            .count();
        let common = lines[first..]
            .iter()
            .rev()
            .zip(target[first..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        changes.push((
            first,
            lines.len() - common,
            target[first..target.len() - common].concat(),
        ));
    }
    changes.sort_by_key(|c| c.0);
    if changes
        .windows(2)
        .all(|pair| pair[0].1 <= pair[1].0 && pair[0].0 != pair[1].0)
    {
        let mut result = String::new();
        let mut offset = 0;
        for (start, end, replacement) in changes {
            result.extend(lines[offset..start].iter().copied());
            result.push_str(&replacement);
            offset = end;
        }
        result.extend(lines[offset..].iter().copied());
        return Some(result);
    }
    // A contributor may have changed several separate hunks. Ask Git to merge
    // text only. Any conflict or unavailable executable leaves variants for review.
    let (first, rest) = versions.split_first()?;
    rest.iter().try_fold(first.to_string(), |prior, body| {
        merge_hunks(scratch, base, &prior, body)
    })
}

fn merge_hunks(scratch: &Path, base: &str, left: &str, right: &str) -> Option<String> {
    for (name, value) in [("ours", left), ("base", base), ("theirs", right)] {
        fs::write(scratch.join(name), value).ok()?;
    }
    let result = std::process::Command::new("/usr/bin/git")
        .current_dir(scratch)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", scratch.parent()?)
        .args(["merge-file", "-p", "--diff3", "ours", "base", "theirs"])
        .output()
        .ok()?;
    if !result.status.success() {
        return None;
    }
    String::from_utf8(result.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(path: &str, content: &str) -> Proposal {
        Proposal {
            path: path.into(),
            content: content.into(),
        }
    }

    #[test]
    fn interleaved_edits_are_independent_of_worker_order() {
        let scratch = Scratch::create().unwrap();
        let base = "a\r\nb\r\nc";
        let versions = ["A\r\nb\r\nc", "a\r\nb\r\nC", "a\r\nB\r\nc"];
        assert_eq!(
            merge_text(&scratch.0, base, &versions).unwrap(),
            "A\r\nB\r\nC"
        );
        let changes = ["start\na\nb\n", "a\nB\n"];
        assert_eq!(
            merge_text(&scratch.0, "a\nb\n", &changes).unwrap(),
            "start\na\nB\n"
        );
    }

    #[test]
    fn different_new_files_at_same_path_block_all_changes() {
        let scratch = Scratch::create().unwrap();
        let cancel = RunCancellation::default();
        let mut batch = WorkspaceBatch::snapshot(scratch.0.to_str().unwrap(), &cancel).unwrap();
        let changes = [edit("a", "one"), edit("b", "two"), edit("b", "three")];
        assert!(batch.combine(changes.iter()).is_err());
        assert!(batch.current.is_empty());
        let same = [edit("b", "one"), edit("b", "one")];
        assert_eq!(batch.combine(same.iter()).unwrap(), vec!["b"]);
    }

    #[test]
    fn external_edit_during_publication_restores_previous_writes() {
        use std::cell::Cell;
        let scratch = Scratch::create().unwrap();
        let cancel = RunCancellation::default();
        for name in ["a", "c"] {
            fs::write(scratch.0.join(name), "old").unwrap();
        }
        let mut batch = WorkspaceBatch::snapshot(scratch.0.to_str().unwrap(), &cancel).unwrap();
        let changes = [edit("a", "changed"), edit("b", "new"), edit("c", "changed")];
        batch.combine(changes.iter()).unwrap();
        let checked = Cell::new(false);
        let result = batch.publish(&cancel, || {
            if checked.replace(true) {
                fs::write(scratch.0.join("c"), "external").unwrap();
            }
            Ok(())
        });
        assert!(result.unwrap_err().contains("已撤回"));
        assert_eq!(fs::read_to_string(scratch.0.join("a")).unwrap(), "old");
        assert!(!scratch.0.join("b").exists());
        assert_eq!(fs::read_to_string(scratch.0.join("c")).unwrap(), "external");
    }
}
