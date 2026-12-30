//! 受控目录中的文件与变更。此层不依赖模型、工具定义、运行服务或数据库。
use crate::cancellation::RunCancellation;
use cap_fs_ext::{DirExt, FollowSymlinks, MetadataExt, OpenOptionsFollowExt, OpenOptionsSyncExt};
use cap_std::{
    ambient_authority,
    fs::{Dir, File, Metadata, OpenOptions},
};
use cap_tempfile::TempFile;
use std::{
    ffi::OsStr,
    io::{self, ErrorKind, Read, Write},
    path::{Component, Path},
};

mod identity;
mod publication;
mod search;
#[cfg(test)]
mod tests;

pub use identity::{PathId, PathIndex};
pub use publication::{Delta, apply_changes, document_changes};
pub use search::search;

/// 工作目录可由项目绑定，也可供独立会话使用。ID 按规范化路径复用。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Workspace {
    pub id: i64,
    pub root: String,
}

static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_BYTES: usize = 64 * 1024;

fn checked(cancel: &RunCancellation) -> io::Result<()> {
    if cancel.is_cancelled() {
        Err(io::Error::new(ErrorKind::Interrupted, "文件变更已取消"))
    } else {
        Ok(())
    }
}

pub fn normalize_root(root: &str) -> Result<String, String> {
    let root = Path::new(root);
    if !root.is_absolute() {
        return Err("工作目录需要使用绝对路径".into());
    }
    let root = root
        .canonicalize()
        .map_err(|e| format!("无法打开工作目录：{e}"))?;
    check_root(&root)?;
    root.into_os_string()
        .into_string()
        .map_err(|_| "工作目录路径需要使用 UTF-8".into())
}

fn check_root(root: &Path) -> Result<(), String> {
    open_root(root)
        .map(drop)
        .map_err(|e| format!("无法打开工作目录：{e}"))
}

// 从文件系统根逐级打开已规范化的工作目录，重启后也拒绝被换成符号链接的目录。
fn open_root(root: &Path) -> io::Result<Dir> {
    let anchor = root
        .ancestors()
        .last()
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("工作目录无效"))?;
    let dir = Dir::open_ambient_dir(anchor, ambient_authority())?;
    descend(dir, root.strip_prefix(anchor).unwrap())
}

pub fn document_directory(root: &str, path: &str) -> io::Result<Dir> {
    descend(open_root(Path::new(root))?, Path::new(path))
}

/// 默认工作区的 ID 已按固定路径登记。逐级创建并打开，防止跟随链接到另一工作区。
pub(crate) fn prepare_documents_workspace(home: &Path) -> io::Result<()> {
    let mut dir = open_root(home)?;
    for name in ["Documents", "DogO"] {
        dir = match dir.open_dir_nofollow(name) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Err(e) = dir.create_dir(name)
                    && e.kind() != ErrorKind::AlreadyExists
                {
                    return Err(e);
                }
                dir.open_dir_nofollow(name)?
            }
            result => result?,
        };
    }
    Ok(())
}

/// 仅查看直接子目录，调用方控制扫描条数。根目录不可访问时将错误交给调用方。
pub fn subdirectories(root: &str, path: &str, limit: usize) -> io::Result<Vec<String>> {
    let Ok(dir) = descend(open_root(Path::new(root))?, Path::new(path)) else {
        return Ok(vec![]);
    };
    let mut names = vec![];
    for entry in dir.entries()?.take(limit) {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str()
            && entry.file_type()?.is_dir()
        {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

fn descend(mut dir: Dir, relative: &Path) -> io::Result<Dir> {
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => dir = dir.open_dir_nofollow(name)?,
            _ => return Err(io::Error::other("路径超出项目的工作目录")),
        }
    }
    Ok(dir)
}

fn file_path(path: &str) -> io::Result<&Path> {
    // Path 会规范化末尾的分隔符和 "."，先按调用者传入的最后一段检查。
    if matches!(path.rsplit(std::path::is_separator).next(), Some("" | ".")) {
        return Err(io::Error::other("请提供文件路径，末尾需要是文件名"));
    }
    let path = Path::new(path);
    if path.file_name().is_none()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(io::Error::other("请提供工作目录内的相对文件路径"));
    }
    Ok(path)
}

/// 副本和写入日志共用相对路径，保留原始大小写，不跟随链接。
pub fn normalized_file(path: &str) -> io::Result<String> {
    let path = file_path(path)?;
    let normalized: std::path::PathBuf = path
        .strip_prefix(".")
        .unwrap_or(path)
        .components()
        .collect();
    Ok(normalized.to_string_lossy().into_owned())
}

fn parent<'p>(root: &str, path: &'p str) -> io::Result<(Dir, &'p OsStr)> {
    let path = file_path(path)?;
    let name = path.file_name().unwrap();
    let dir = descend(open_root(Path::new(root))?, path.parent().unwrap())?;
    Ok((dir, name))
}

fn open_regular(dir: &Dir, name: &OsStr, write: bool) -> io::Result<(File, Metadata)> {
    if !dir.symlink_metadata(name)?.is_file() {
        return Err(io::Error::other("仅支持普通文件，无法访问链接或特殊文件"));
    }
    let mut options = OpenOptions::new();
    options
        .read(!write)
        .write(write)
        .follow(FollowSymlinks::No)
        .nonblock(true);
    let file = dir.open_with(name, &options)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(io::Error::other("仅支持普通文件，无法访问链接或特殊文件"));
    }
    Ok((file, metadata))
}

pub fn read(root: &str, path: &str) -> io::Result<String> {
    let (dir, name) = parent(root, path)?;
    text(&dir, name, MAX_BYTES)
}

fn text(dir: &Dir, name: &OsStr, limit: usize) -> io::Result<String> {
    let (file, metadata) = open_regular(dir, name, false)?;
    if metadata.len() > limit as u64 {
        return Err(io::Error::other(format!("文件超过 {} KiB", limit / 1024)));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit || bytes.contains(&0) {
        return Err(io::Error::other("不支持超限或二进制文件"));
    }
    String::from_utf8(bytes).map_err(|_| io::Error::other("文件需要使用 UTF-8 编码"))
}

/// 读取片段与文件版本来自同一次读取。只读分工无需制作可写副本或取得替换许可。
pub fn read_passage(
    root: &str,
    path: &str,
    start: Option<usize>,
    end: Option<usize>,
) -> io::Result<(String, ring::digest::Digest, bool)> {
    let (dir, name) = parent(root, path)?;
    let full = start.is_none() && end.is_none();
    let source = text(&dir, name, MAX_SOURCE)?;
    let first = start.unwrap_or(1);
    let last = end.unwrap_or(usize::MAX);
    if first == 0 || last < first {
        return Err(io::Error::other("行号从 1 开始，结束行不得小于起始行"));
    }
    let result = if full {
        None
    } else {
        let lines = source
            .split_inclusive('\n')
            .skip(first - 1)
            .take(last - (first - 1))
            .collect::<String>();
        if lines.is_empty() && first > 1 {
            return Err(io::Error::other("起始行超过文件末尾"));
        }
        Some(lines)
    };
    if result.as_ref().unwrap_or(&source).len() > MAX_BYTES {
        return Err(io::Error::other(
            "读取内容超过 64 KiB，请用 start_line 和 end_line 分段读取",
        ));
    }
    let complete = result.as_ref().is_none_or(|s| s.len() == source.len());
    let version = hash(&source);
    Ok((result.unwrap_or(source), version, complete))
}

pub fn file_version(root: &str, path: &str) -> io::Result<ring::digest::Digest> {
    let (dir, name) = parent(root, path)?;
    Ok(hash(&text(&dir, name, MAX_SOURCE)?))
}

fn hash(content: &str) -> ring::digest::Digest {
    ring::digest::digest(&ring::digest::SHA256, content.as_bytes())
}

/// 在文件写回的临界区内调用。调用方记录失败时，工作区负责撤销已完成的修改。
#[derive(Clone, Copy)]
pub enum ChangeSet<'a> {
    Direct(&'a Delta),
    Batch(&'a [Delta]),
}

type Cause = Box<dyn std::error::Error + Send + Sync>;
type Journal = dyn Fn(ChangeSet<'_>) -> Result<(), Cause> + Send + Sync;

/// 工作区写入已进入变更记录阶段。保留原始错误和回滚结果，调用方可据此停止任务。
#[derive(Debug)]
pub struct JournalError {
    cause: Cause,
    rollback: String,
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.rollback)
    }
}

impl std::error::Error for JournalError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

#[derive(Default)]
pub struct FileAccess {
    journal: Option<Box<Journal>>,
    // 各执行上下文须独立读取基础版本。
    seen: std::sync::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, (ring::digest::Digest, bool)>,
    >,
}

impl FileAccess {
    #[cfg(test)]
    fn inspected(&self, root: &str, path: &str) -> bool {
        let version = self
            .seen
            .lock()
            .unwrap()
            .get(&Path::new(root).join(path))
            .copied();
        matches!(version, Some((expected, true)) if read(root, path).is_ok_and(|s| hash(&s).as_ref() == expected.as_ref()))
    }

    pub fn tracked(
        journal: impl Fn(ChangeSet<'_>) -> Result<(), Cause> + Send + Sync + 'static,
    ) -> Self {
        Self {
            journal: Some(Box::new(journal)),
            ..Default::default()
        }
    }
    fn apply(
        &self,
        root: &str,
        changes: ChangeSet<'_>,
        cancel: &RunCancellation,
    ) -> io::Result<()> {
        let deltas = match changes {
            ChangeSet::Direct(delta) => std::slice::from_ref(delta),
            ChangeSet::Batch(batch) => batch,
        };
        // 发布接口把失败原因拼入回滚说明，另存这次提交的错误对象以便宿主识别。
        let mut failure = None;
        let record = || {
            let Some(journal) = &self.journal else {
                return Ok(());
            };
            journal(changes).map_err(|cause| {
                let message = cause.to_string();
                failure = Some(cause);
                message
            })
        };
        apply_changes(root, deltas, cancel, || Ok(()), record).map_err(|rollback| match failure {
            Some(cause) => io::Error::other(JournalError { cause, rollback }),
            None => io::Error::other(rollback),
        })
    }

    pub fn read_file(
        &self,
        root: &str,
        path: &str,
        start: Option<usize>,
        end: Option<usize>,
    ) -> io::Result<String> {
        let (result, version, complete) = read_passage(root, path, start, end)?;
        // Rereading a passage does not undo a full read of the same version.
        let key = Path::new(root).join(path);
        let mut seen = self.seen.lock().unwrap();
        let inspected = complete
            || seen
                .get(&key)
                .is_some_and(|(previous, all)| *all && previous.as_ref() == version.as_ref());
        seen.insert(key, (version, inspected));
        Ok(result)
    }

    pub fn relocate(
        &self,
        root: &str,
        path: &str,
        destination: Option<&str>,
        cancel: &RunCancellation,
    ) -> io::Result<String> {
        let key = Path::new(root).join(path);
        let expected = self
            .seen
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .filter(|(_, full)| *full)
            .ok_or_else(|| io::Error::other("移动或删除前必须先完整读取源文件"))?;
        let source = read(root, path)?;
        if hash(&source).as_ref() != expected.0.as_ref() {
            return Err(io::Error::other("源文件已变化，请重新读取"));
        }
        let mut changes = vec![];
        if let Some(to) = destination {
            changes.push(Delta {
                path: to.into(),
                before: None,
                after: Some(source.clone()),
            });
        }
        changes.push(Delta {
            path: path.into(),
            before: Some(source.clone()),
            after: None,
        });
        self.apply(root, ChangeSet::Batch(&changes), cancel)?;
        let mut seen = self.seen.lock().unwrap();
        seen.remove(&key);
        if let Some(to) = destination {
            seen.insert(Path::new(root).join(to), (hash(&source), true));
        }
        Ok(serde_json::json!({"success":true,"path":path,"destination":destination}).to_string())
    }

    pub fn edit(
        &self,
        root: &str,
        path: &str,
        old: &str,
        end: Option<&str>,
        new: &str,
        cancel: &RunCancellation,
    ) -> io::Result<FileChange> {
        if old.is_empty()
            || old.len() > MAX_BYTES
            || new.len() > MAX_BYTES
            || end.is_some_and(|s| {
                s.trim().is_empty() || s.len() > MAX_BYTES || old.trim().is_empty()
            })
        {
            return Err(io::Error::other(
                "原片段和两端定位文字不能为空，各片段最多 64 KiB",
            ));
        }
        self.change(root, path, Some((old, end)), new, cancel)
    }

    pub fn write(
        &self,
        root: &str,
        path: &str,
        content: &str,
        cancel: &RunCancellation,
    ) -> io::Result<FileChange> {
        if content.len() > MAX_BYTES {
            return Err(io::Error::other("内容超过 64 KiB"));
        }
        self.change(root, path, None, content, cancel)
    }
}
/// A bounded preview of the changed region. Never pass this audit entry to a model.
#[derive(Debug, serde::Serialize)]
pub struct FileChange {
    pub summary: String,
    first_line: usize,
    before: String,
    after: String,
    truncated: bool,
    created: bool,
}

impl FileChange {
    fn new(source: &str, content: &str, created: bool) -> Self {
        let prefix = source
            .split_inclusive('\n')
            .zip(content.split_inclusive('\n'))
            .take_while(|(left, right)| left == right)
            .map(|(line, _)| line.len())
            .sum::<usize>();
        let before = &source[prefix..];
        let after = &content[prefix..];
        let suffix = before
            .split_inclusive('\n')
            .rev()
            .zip(after.split_inclusive('\n').rev())
            .take_while(|(left, right)| left == right)
            .map(|(line, _)| line.len())
            .sum::<usize>();
        let clip = |text: &str| {
            let changed = &text[..text.len() - suffix];
            let excerpt = &changed[..changed.floor_char_boundary(changed.len().min(8192))];
            let preview = excerpt.split_inclusive('\n').take(100).collect::<String>();
            let shortened = preview.len() < changed.len();
            (preview, shortened)
        };
        let (before, short_before) = clip(before);
        let (after, short_after) = clip(after);
        Self {
            summary: format!("已写入 {} 字节", content.len()),
            first_line: source[..prefix].bytes().filter(|b| *b == b'\n').count() + 1,
            before,
            after,
            truncated: short_before || short_after,
            created,
        }
    }
}

fn unique_position(source: &str, needle: &str, field: &str) -> io::Result<usize> {
    let Some(position) = source.find(needle) else {
        return Err(io::Error::other(format!(
            "{field} 未匹配到原片段，请重新读取后逐字复制"
        )));
    };
    // find/rfind also detect overlapping matches such as "aa" in "aaa".
    if source.rfind(needle) != Some(position) {
        return Err(io::Error::other(format!("{field} 匹配多处，请增加上下文")));
    }
    Ok(position)
}

impl FileAccess {
    fn change(
        &self,
        root: &str,
        path: &str,
        old: Option<(&str, Option<&str>)>,
        new: &str,
        cancel: &RunCancellation,
    ) -> io::Result<FileChange> {
        if new.contains(char::from(0)) {
            return Err(io::Error::other("仅支持文本内容"));
        }
        let location = parent(root, path);
        let key = Path::new(root).join(path);
        let seen = self.seen.lock().unwrap().get(&key).copied();
        let conflict = || io::Error::other("文件与读取时不一致，未写入。请重新读取并合并变更");
        let (source, content) = match location
            .and_then(|(dir, name)| open_regular(&dir, name, true).map(|_| (dir, name)))
        {
            Ok((dir, name)) => {
                let (expected, full) = seen
                    .ok_or_else(|| io::Error::other("替换已有文件前请在本次任务中先 read_file"))?;
                let source = text(&dir, name, MAX_SOURCE)?;
                if hash(&source).as_ref() != expected.as_ref() {
                    return Err(conflict());
                }
                let updated = if let Some((start, end)) = old {
                    let field = if end.is_some() {
                        "start_text"
                    } else {
                        "old_text"
                    };
                    let first = unique_position(&source, start, field)?;
                    let mut last = first + start.len();
                    if let Some(end) = end {
                        if !full {
                            return Err(io::Error::other("使用 edit_range 前请先完整读取文件"));
                        }
                        let position = unique_position(&source, end, "end_text")?;
                        if position < last {
                            return Err(io::Error::other(
                                "end_text 必须在 start_text 之后且不能重叠。若已有完整待替换原文，请改用 edit_file。",
                            ));
                        }
                        last = position + end.len();
                    }
                    if last - first > MAX_BYTES || &source[first..last] == new {
                        return Err(io::Error::other("新旧片段应不同且各自不超过 64 KiB"));
                    }
                    let mut updated = source.clone();
                    updated.replace_range(first..last, new);
                    updated
                } else {
                    if !full || source.len() > MAX_BYTES {
                        return Err(io::Error::other(
                            "分段读取或超过 64 KiB 的文件请使用 edit_file 局部修改",
                        ));
                    }
                    new.to_owned()
                };
                if updated.len() > MAX_SOURCE {
                    return Err(io::Error::other("修改后文件超过 2 MiB"));
                }
                (source, updated)
            }
            Err(e) if e.kind() == ErrorKind::NotFound && seen.is_none() && old.is_none() => {
                (String::new(), new.to_owned())
            }
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(conflict()),
            Err(e) => return Err(e),
        };
        let delta = Delta {
            path: normalized_file(path)?,
            before: seen.map(|_| source.clone()),
            after: Some(content.clone()),
        };
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "回合已取消"));
        }
        self.apply(root, ChangeSet::Direct(&delta), cancel)?;
        self.seen
            .lock()
            .unwrap()
            .insert(key, (hash(&content), seen.is_none_or(|(_, full)| full)));

        Ok(FileChange::new(&source, &content, seen.is_none()))
    }
}
