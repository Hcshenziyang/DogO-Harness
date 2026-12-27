//! 任务私有的快照和候选副本。合并先作用于内存中的文本，发布变更是单独的一步。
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

/// 只有版本冲突可以交给合并助手。受限路径等错误需要直接终止。
#[derive(Debug)]
pub enum MergeError {
    Conflict(String),
    Restricted(PathBuf),
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict(paths) => write!(
                f,
                "合并冲突：{paths}。请在执行记录中核对各任务版本，原目录未修改"
            ),
            Self::Restricted(path) => write!(f, "协作不允许写入 {}", path.display()),
        }
    }
}
impl std::error::Error for MergeError {}

#[derive(Clone, Serialize, serde::Deserialize)]
pub struct Proposal {
    pub path: PathBuf,
    pub content: Option<String>,
}

impl FileAccess {
    pub fn proposals(&self, root: &str) -> io::Result<Vec<Proposal>> {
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
                let content = match text(&dir, name, MAX_SOURCE) {
                    Ok(s) => Some(s),
                    Err(e) if e.kind() == ErrorKind::NotFound => None,
                    Err(e) => return Err(e),
                };
                bytes += content.as_ref().map_or(0, String::len);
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

fn git_command(path: &Path, args: &[&str]) -> io::Result<String> {
    let output = std::process::Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(path)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=DogO",
            "-c",
            "user.email=task@dogo.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().into())
}

pub fn commit_copy(path: &Path, label: &str) -> io::Result<String> {
    let scratch = path
        .parent()
        .ok_or_else(|| io::Error::other("缺少副本目录"))?;
    let metadata = path.join(".git");
    let expected = scratch
        .join("history.git")
        .join("worktrees")
        .join(path.file_name().unwrap());
    let marker = format!("gitdir: {}", expected.display());
    if !fs::symlink_metadata(&metadata)?.is_file() || fs::read_to_string(metadata)?.trim() != marker
    {
        return Err(io::Error::other("隔离仓库元数据不匹配"));
    }
    git_command(path, &["add", "--all", "--force", "--", "."])?;
    git_command(path, &["commit", "--allow-empty", "-m", label])?;
    git_command(path, &["rev-parse", "HEAD"])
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

#[derive(Clone)]
pub struct WorkspaceBatch {
    root: String,
    scratch: Arc<Scratch>,
    dirs: Vec<PathBuf>,
    skipped: usize,
    examples: Vec<String>,
    original: Tree,
    current: Tree,
    touched: BTreeSet<PathBuf>,
}

fn excluded(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name.ends_with(".connections") {
        return true;
    }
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

impl WorkspaceBatch {
    pub fn snapshot(root: &str, cancel: &RunCancellation) -> io::Result<Self> {
        let mut pending = vec![(open_root(Path::new(root))?, PathBuf::new())];
        let mut original = Tree::new();
        let mut dirs = Vec::new();
        let mut skipped = 0;
        let mut examples = BTreeSet::new();
        let mut skip = |path: &Path| {
            skipped += 1;
            examples.insert(path.to_string_lossy().into_owned());
            if examples.len() > 8 {
                examples.pop_last();
            }
        };
        let mut remaining = MAX_TOTAL;
        let mut entries = MAX_ENTRIES;
        while let Some((dir, prefix)) = pending.pop() {
            for entry in dir.entries()? {
                checked(cancel)?;
                let entry = entry?;
                let path = prefix.join(entry.file_name());
                let Some(name) = path.file_name().and_then(OsStr::to_str) else {
                    skip(&path);
                    continue;
                };
                if excluded(name) {
                    skip(&path);
                    continue;
                }
                entries = entries
                    .checked_sub(1)
                    .ok_or_else(|| io::Error::other("协作快照超过 20000 项，请选择更具体的目录"))?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    if path.components().count() > 64 {
                        return Err(io::Error::other("协作目录层级过深"));
                    }
                    pending.push((dir.open_dir_nofollow(name)?, path.clone()));
                    dirs.push(path);
                } else if kind.is_file() {
                    let meta = dir.symlink_metadata(name)?;
                    if meta.nlink() != 1 || meta.len() > MAX_SOURCE as u64 {
                        skip(&path);
                        continue;
                    }
                    let Ok(content) = text(&dir, OsStr::new(name), MAX_SOURCE) else {
                        skip(&path);
                        continue;
                    };
                    remaining = remaining.checked_sub(content.len()).ok_or_else(|| {
                        io::Error::other("协作快照超过 64 MiB，请选择更具体的目录")
                    })?;
                    original.insert(path, Arc::from(content));
                } else {
                    skip(&path);
                }
            }
        }
        Ok(Self {
            root: root.into(),
            scratch: Arc::new(Scratch::create()?),
            dirs,
            skipped,
            examples: examples.into_iter().collect(),
            current: original.clone(),
            original,
            touched: Default::default(),
        })
    }

    pub fn combine_roots(
        batches: &BTreeMap<i64, Self>,
        cancel: &RunCancellation,
    ) -> io::Result<String> {
        let first = batches
            .values()
            .next()
            .ok_or_else(|| io::Error::other("没有工作目录"))?;
        let folder = first.scratch.0.join("review");
        fs::create_dir(&folder)?;
        for (space, batch) in batches {
            let root = batch.checkout(usize::MAX, cancel)?;
            fs::rename(root, folder.join(format!("repo-{space}")))?;
        }
        Ok(folder.to_string_lossy().into_owned())
    }

    /// 仅供本地预检，模型不会看到未进入快照的文件名。
    pub fn skipped(&self) -> (usize, Vec<String>) {
        (self.skipped, self.examples.clone())
    }

    pub fn coverage(&self) -> (usize, usize) {
        (
            self.current.len(),
            self.current.values().map(|s| s.len()).sum(),
        )
    }

    /// 授权目录和文件使用同一种相对路径规则。拒绝可经规范化歧义绕过的路径。
    pub fn safe_path(name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 2048
            && !name.chars().any(char::is_control)
            && name
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !excluded(part))
            && Path::new(name)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
    }

    /// 每个增量的 before 是该执行者开始时看到的正文，可能已经包含前置任务的修改。
    pub fn merge_deltas(&mut self, deltas: &[Delta]) -> Result<(), MergeError> {
        let mut base = self.clone();
        let mut proposals = Vec::with_capacity(deltas.len());
        for d in deltas {
            if !Self::safe_path(&d.path) {
                return Err(MergeError::Restricted(d.path.clone().into()));
            }
            if let Some(before) = &d.before {
                base.current
                    .insert(d.path.clone().into(), Arc::from(before.as_str()));
            } else {
                base.current.remove(Path::new(&d.path));
            }
            proposals.push(Proposal {
                path: d.path.clone().into(),
                content: d.after.clone(),
            });
        }
        self.incorporate(&base, &proposals)
    }

    pub fn fingerprint(&self) -> String {
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        for (path, text) in &self.current {
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update(&[0]);
            hash.update(text.as_bytes());
            hash.update(&[0]);
        }
        format!("{:?}", hash.finish())
    }

    // Incorporate edits relative to the exact input of this worker. Unrelated
    // branches may share a file, so compose a three-way merge at each edge.
    pub fn incorporate(&mut self, base: &Self, changes: &[Proposal]) -> Result<(), MergeError> {
        let mut edits = Vec::new();
        for change in changes {
            let path = &change.path;
            let before = base.base(path);
            let current = self.base(path);
            let incoming = change.content.as_deref();
            if before == incoming || current == incoming {
                continue;
            }
            if current == before {
                edits.push(change.clone());
                continue;
            }
            if let (Some(a), Some(b), Some(c)) = (before, current, incoming)
                && let Some(content) = merge_text(&self.scratch.0, a, &[b, c])
            {
                edits.push(Proposal {
                    path: path.clone(),
                    content: Some(content),
                });
            } else {
                return Err(MergeError::Conflict(path.display().to_string()));
            }
        }
        self.combine(edits.iter()).map(|_| ())
    }

    pub fn checkout(&self, ordinal: usize, cancel: &RunCancellation) -> io::Result<String> {
        self.checkout_for(ordinal, cancel, false)
    }

    pub fn checkout_for(
        &self,
        ordinal: usize,
        cancel: &RunCancellation,
        git: bool,
    ) -> io::Result<String> {
        let work = self.scratch.0.join(format!("task-{ordinal}"));
        if git {
            let bare = self.scratch.0.join("history.git");
            if !bare.exists() {
                git_command(
                    &self.scratch.0,
                    &["init", "--bare", "--quiet", "history.git"],
                )?;
                // Older Apple Git needs an existing commit to create a worktree.
                // Start every task at the same empty tree, never at another task's tip.
                let tree = git_command(&bare, &["mktree"])?;
                let base = git_command(&bare, &["commit-tree", &tree, "-m", "Empty base"])?;
                git_command(&bare, &["update-ref", "HEAD", &base])?;
            }
            git_command(
                &bare,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "-b",
                    &format!("codex/task-{ordinal}"),
                    work.to_str().unwrap(),
                    "HEAD",
                ],
            )?;
        } else {
            fs::create_dir(&work)?;
        }
        for dir in &self.dirs {
            checked(cancel)?;
            fs::create_dir(work.join(dir))?;
        }
        for (path, body) in &self.current {
            checked(cancel)?;
            fs::create_dir_all(work.join(path).parent().unwrap())?;
            fs::File::create_new(work.join(path))?.write_all(body.as_bytes())?;
        }
        if git {
            commit_copy(&work, "Snapshot")?;
        }
        work.into_os_string()
            .into_string()
            .map_err(|_| io::Error::other("临时目录路径不是 UTF-8"))
    }

    /// All siblings see exactly the same base. Only update the in-memory tree after
    /// every proposal has merged successfully.
    pub fn combine<'a>(
        &mut self,
        edits: impl Iterator<Item = &'a Proposal>,
    ) -> Result<Vec<String>, MergeError> {
        let mut removed = Vec::new();
        let mut next = Tree::new();
        let mut by_file: BTreeMap<&PathBuf, Vec<Option<&str>>> = BTreeMap::new();
        let mut conflicts = Vec::new();
        for edit in edits {
            let path = &edit.path;
            let base = self.current.get(path).map(AsRef::as_ref);
            if base == edit.content.as_deref() {
                continue;
            }
            if path
                .components()
                .any(|c| !matches!(c,Component::Normal(n) if !excluded(&n.to_string_lossy())))
            {
                return Err(MergeError::Restricted(path.clone()));
            }
            let versions = by_file.entry(path).or_default();
            if !versions.contains(&edit.content.as_deref()) {
                versions.push(edit.content.as_deref());
            }
        }
        for (path, versions) in by_file {
            let merged = match versions.as_slice() {
                [None] => {
                    removed.push(path.clone());
                    continue;
                }
                [Some(only)] => Some(only.to_string()),
                _ if versions.contains(&None) => None,
                _ => self.base(path).and_then(|base| {
                    merge_text(
                        &self.scratch.0,
                        base,
                        &versions.into_iter().flatten().collect::<Vec<_>>(),
                    )
                }),
            };
            if let Some(content) = merged.filter(|s| s.len() <= MAX_SOURCE) {
                next.insert(path.clone(), Arc::from(content));
            } else {
                conflicts.push(path.display().to_string());
            }
        }
        if !conflicts.is_empty() {
            return Err(MergeError::Conflict(conflicts.join("、")));
        }
        let files = next
            .keys()
            .chain(removed.iter())
            .map(|p| p.display().to_string())
            .collect();
        for path in removed {
            self.current.remove(&path);
            self.touched.insert(path);
        }
        self.touched.extend(next.keys().cloned());
        self.current.extend(next);
        Ok(files)
    }

    /// 共享快照中的不可变文本。步骤验收比较其输入，合并验收比较项目初始内容。
    pub fn input_text(&self, path: &Path) -> Option<Arc<str>> {
        self.current.get(path).cloned()
    }

    pub fn original_text(&self, path: &Path) -> Option<&str> {
        self.original.get(path).map(AsRef::as_ref)
    }

    pub fn base(&self, path: &Path) -> Option<&str> {
        self.current.get(path).map(AsRef::as_ref)
    }

    pub fn root(&self) -> &str {
        &self.root
    }
    pub fn changed_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.touched
            .iter()
            .filter(|p| self.original.get(*p) != self.current.get(*p))
    }

    pub fn changes(&self) -> Vec<Delta> {
        self.changed_paths()
            .map(|path| Delta {
                path: path.to_string_lossy().into_owned(),
                before: self.original.get(path).map(|s| s.to_string()),
                after: self.current.get(path).map(|s| s.to_string()),
            })
            .collect()
    }

    #[cfg(test)]
    fn publish(
        &self,
        cancel: &RunCancellation,
        authorize: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        apply_changes(&self.root, &self.changes(), cancel, authorize, || Ok(()))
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
            content: Some(content.into()),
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
        assert!(matches!(
            batch.combine(changes.iter()),
            Err(MergeError::Conflict(_))
        ));
        assert!(matches!(
            batch.combine([edit("../escape", "bad")].iter()),
            Err(MergeError::Restricted(_))
        ));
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
