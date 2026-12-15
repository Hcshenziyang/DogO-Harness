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

mod workspaces;
pub(crate) use workspaces::{
    Delta, Proposal, WorkspaceBatch, apply_changes, apply_workspaces, commit_copy, document_changes,
};
static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_BYTES: usize = 64 * 1024;

pub(crate) fn normalize_root(root: &str) -> Result<String, String> {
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

pub(super) fn document_directory(root: &str, path: &str) -> io::Result<Dir> {
    descend(open_root(Path::new(root))?, Path::new(path))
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

fn parent<'p>(root: &str, path: &'p str) -> io::Result<(Dir, &'p OsStr)> {
    // Path 会规范化末尾的分隔符和 "."，先按调用者传入的最后一段检查。
    if matches!(path.rsplit(std::path::is_separator).next(), Some("" | ".")) {
        return Err(io::Error::other("请提供文件路径，末尾需要是文件名"));
    }
    let path = Path::new(path);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("请提供工作目录内的相对文件路径"))?;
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

pub(super) fn read(root: &str, path: &str) -> io::Result<String> {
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

fn hash(content: &str) -> ring::digest::Digest {
    ring::digest::digest(&ring::digest::SHA256, content.as_bytes())
}

#[derive(Default)]
pub(super) struct FileAccess {
    pub(super) journal: Option<(crate::store::SqliteStore, i64)>,
    written: std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
    // Each participant must read its own base version, even within a shared workflow.
    seen: std::sync::Mutex<
        std::collections::BTreeMap<std::path::PathBuf, (ring::digest::Digest, bool)>,
    >,
}

impl FileAccess {
    pub(super) fn inspected(&self, root: &str, path: &str) -> bool {
        let version = self
            .seen
            .lock()
            .unwrap()
            .get(&Path::new(root).join(path))
            .copied();
        matches!(version, Some((expected, true)) if read(root, path).is_ok_and(|s| hash(&s).as_ref() == expected.as_ref()))
    }

    pub(super) fn tracked(store: crate::store::SqliteStore, run: i64) -> Self {
        Self {
            journal: Some((store, run)),
            ..Default::default()
        }
    }
    pub(super) fn read_file(
        &self,
        root: &str,
        path: &str,
        start: Option<usize>,
        end: Option<usize>,
    ) -> io::Result<String> {
        let (dir, name) = parent(root, path)?;
        let full = start.is_none() && end.is_none();
        let source = text(&dir, name, MAX_SOURCE)?;
        let first = start.unwrap_or(1);
        let last = end.unwrap_or(usize::MAX);
        if first == 0 || last < first {
            return Err(io::Error::other("行号从 1 开始，结束行不得小于起始行"));
        }
        let result = if full {
            source.clone()
        } else {
            let lines = source
                .split_inclusive('\n')
                .skip(first - 1)
                .take(last - (first - 1))
                .collect::<String>();
            if lines.is_empty() && first > 1 {
                return Err(io::Error::other("起始行超过文件末尾"));
            }
            lines
        };
        if result.len() > MAX_BYTES {
            return Err(io::Error::other(
                "读取内容超过 64 KiB，请用 start_line 和 end_line 分段读取",
            ));
        }
        // Rereading a passage does not undo a full read of the same version.
        let key = Path::new(root).join(path);
        let version = hash(&source);
        let mut seen = self.seen.lock().unwrap();
        let inspected = full
            || source == result
            || seen
                .get(&key)
                .is_some_and(|(previous, all)| *all && previous.as_ref() == version.as_ref());
        seen.insert(key, (version, inspected));
        Ok(result)
    }

    pub(super) fn relocate(
        &self,
        root: &str,
        path: &str,
        destination: Option<&str>,
        cancel: &RunCancellation,
    ) -> Result<String, String> {
        let key = Path::new(root).join(path);
        let expected = self
            .seen
            .lock()
            .unwrap()
            .get(&key)
            .copied()
            .filter(|(_, full)| *full)
            .ok_or("移动或删除前必须先完整读取源文件")?;
        let source = read(root, path).map_err(|e| e.to_string())?;
        if hash(&source).as_ref() != expected.0.as_ref() {
            return Err("源文件已变化，请重新读取".into());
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
        apply_changes(
            root,
            &changes,
            cancel,
            || Ok(()),
            || {
                if let Some((store, run)) = &self.journal {
                    store
                        .record_batch(*run, &changes)
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            },
        )?;
        let mut seen = self.seen.lock().unwrap();
        seen.remove(&key);
        if let Some(to) = destination {
            seen.insert(Path::new(root).join(to), (hash(&source), true));
        }
        self.written
            .lock()
            .unwrap()
            .extend(changes.iter().map(|c| std::path::PathBuf::from(&c.path)));
        Ok(serde_json::json!({"success":true,"path":path,"destination":destination}).to_string())
    }

    pub(super) fn edit(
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

    pub(super) fn write(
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
/// Serialize the final rename with cancellation. Preparing a temporary file does
/// not hold this lock and a cancelled write discards that file on drop.
#[derive(Default)]
pub(crate) struct RunCancellation {
    token: tokio_util::sync::CancellationToken,
    commit: std::sync::Mutex<()>,
}

impl RunCancellation {
    pub(crate) fn cancel(&self) {
        let _guard = self.commit.lock().unwrap();
        self.token.cancel();
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub(crate) async fn cancelled(&self) {
        self.token.cancelled().await
    }

    fn commit_write(&self, replace: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let _guard = self.commit.lock().unwrap();
        if self.token.is_cancelled() {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "回合已取消，文件未替换",
            ));
        }
        replace()
    }
}

/// A bounded preview of the changed region. Never pass this audit entry to a model.
#[derive(Debug, serde::Serialize)]
pub(super) struct FileChange {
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
        let normalized: std::path::PathBuf = Path::new(path).components().collect();
        let delta = Delta {
            path: normalized.to_string_lossy().into_owned(),
            before: seen.map(|_| source.clone()),
            after: Some(content.clone()),
        };
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "回合已取消"));
        }
        apply_changes(
            root,
            std::slice::from_ref(&delta),
            cancel,
            || Ok(()),
            || {
                if let Some((store, run)) = &self.journal {
                    store
                        .record_change(*run, &delta)
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            },
        )
        .map_err(io::Error::other)?;
        self.seen
            .lock()
            .unwrap()
            .insert(key, (hash(&content), seen.is_none_or(|(_, full)| full)));

        self.written
            .lock()
            .unwrap()
            .insert(Path::new(path).components().collect());
        Ok(FileChange::new(&source, &content, seen.is_none()))
    }
}

fn skip_search_entry(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "node_modules" | "dist" | "build" | "vendor" | "__pycache__"
        )
}

fn match_lines(path: &str, text: &str, query: &str, results: &mut Vec<serde_json::Value>) -> bool {
    for (index, line) in text.lines().enumerate() {
        if let Some(offset) = line.find(query) {
            let start = line.floor_char_boundary(offset.saturating_sub(80));
            let excerpt = line[start..].chars().take(220).collect::<String>();
            results.push(serde_json::json!({"path":path,"line":index+1,"text":excerpt}));
            if results.len() >= 50 {
                return true;
            }
        }
    }
    false
}

/// Bound directory traversal, disk reads and output independently. Never follow links.
pub(super) fn search(
    root: &str,
    path: &str,
    query: &str,
    files_only: bool,
    cancel: &RunCancellation,
) -> io::Result<serde_json::Value> {
    if query.len() > 256 || (query.is_empty() && !files_only) {
        return Err(io::Error::other(
            "文本搜索需提供关键词，最多 256 字节。列文件请指定 files_only=true",
        ));
    }
    let base = Path::new(path);
    if cancel.is_cancelled() {
        return Err(io::Error::new(ErrorKind::Interrupted, "搜索已取消"));
    }
    for part in base.components() {
        if let Component::Normal(name) = part
            && skip_search_entry(&name.to_string_lossy())
        {
            return Err(io::Error::other("搜索范围不包含隐藏项、构建目录和依赖目录"));
        }
    }
    let directory = match descend(open_root(Path::new(root))?, base) {
        Ok(dir) => dir,
        Err(error) if error.kind() == ErrorKind::NotADirectory => {
            let (dir, name) = parent(root, path)?;
            let mut results = Vec::new();
            let truncated = if files_only {
                open_regular(&dir, name, false)?;
                if path.contains(query) {
                    results.push(serde_json::json!({"path":path}));
                }
                false
            } else {
                match_lines(path, &text(&dir, name, MAX_SOURCE)?, query, &mut results)
            };
            return Ok(serde_json::json!({"matches":results,"truncated":truncated}));
        }
        Err(error) => return Err(error),
    };
    let mut pending = vec![(directory, base.to_path_buf(), 0)];
    let mut entries = 4096usize;
    let mut budget = 16 * 1024 * 1024usize;
    let mut results = Vec::new();
    let mut incomplete = false;
    'scan: while let Some((dir, prefix, depth)) = pending.pop() {
        if cancel.is_cancelled() {
            return Err(io::Error::new(ErrorKind::Interrupted, "搜索已取消"));
        }
        let mut children = Vec::new();
        for item in dir.entries()? {
            if entries == 0 {
                incomplete = true;
                break;
            }
            entries -= 1;
            let Ok(item) = item else {
                incomplete = true;
                continue;
            };
            let Ok(name) = item.file_name().into_string() else {
                continue;
            };
            if skip_search_entry(&name) {
                continue;
            }
            children.push((name, item));
        }
        children.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, item) in children {
            let relative = prefix.join(&name);
            let display = relative.to_string_lossy();
            let Ok(kind) = item.file_type() else {
                incomplete = true;
                continue;
            };
            if kind.is_dir() {
                if depth >= 12 || pending.len() >= 128 {
                    incomplete = true;
                    continue;
                }
                match dir.open_dir_nofollow(&name) {
                    Ok(sub) => pending.push((sub, relative, depth + 1)),
                    Err(_) => incomplete = true,
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let Ok(metadata) = dir.symlink_metadata(&name) else {
                continue;
            };
            if metadata.nlink() != 1 {
                continue;
            }
            if files_only {
                if display.contains(query) {
                    results.push(serde_json::json!({"path":display}));
                }
            } else {
                let size = metadata.len() as usize;
                if size > budget || size > MAX_SOURCE {
                    incomplete = true;
                    continue;
                }
                budget -= size;
                let Ok(source) = text(&dir, OsStr::new(&name), size) else {
                    continue;
                };
                if match_lines(&display, &source, query, &mut results) {
                    incomplete = true;
                    break 'scan;
                }
            }
            if results.len() >= 50 {
                incomplete = true;
                break 'scan;
            }
        }
        if entries == 0 {
            incomplete = true;
            break;
        }
    }
    Ok(serde_json::json!({"matches":results,"truncated":incomplete}))
}

/// 技能扫描与 read_file 共用目录、符号链接和大小限制。
pub(super) fn skills(
    root: &str,
    bases: &[&str],
) -> io::Result<std::collections::BTreeMap<String, (String, String)>> {
    let mut skills = std::collections::BTreeMap::new();
    for base in bases {
        let directory = match descend(open_root(Path::new(root))?, Path::new(base)) {
            Ok(directory) => directory,
            Err(_) => continue,
        };
        let mut names = Vec::new();
        for entry in directory.entries()?.take(256) {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if entry.file_type()?.is_dir()
                && name.len() <= 64
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                names.push(name);
            }
        }
        names.sort();
        for name in names {
            if skills.len() >= 32 {
                return Ok(skills);
            }
            if skills.contains_key(&name) {
                continue;
            }
            let path = format!("{base}/{name}/SKILL.md");
            if let Ok(body) = read(root, &path) {
                let description = body
                    .lines()
                    .take(20)
                    .find_map(|l| l.strip_prefix("description:"))
                    .or_else(|| body.lines().find_map(|line| line.strip_prefix("# ")))
                    .unwrap_or("");
                skills.insert(name, (path, description.trim().chars().take(240).collect()));
            }
        }
    }
    Ok(skills)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_edits_require_a_complete_current_read_and_two_unique_anchors() {
        let base = std::env::temp_dir().join(format!("dogo-range-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&base).unwrap();
        let dir = base.canonicalize().unwrap();
        let root = dir.to_str().unwrap();
        let run = RunCancellation::default();
        let files = FileAccess::default();
        let source = "前文\n雨停了。\n重复\n重复\n她走出门。\n后文\n";
        let write = |text| std::fs::write(base.join("draft"), text).unwrap();
        let replace = |start, end, new| files.edit(root, "draft", start, Some(end), new, &run);
        write(source);
        files.read_file(root, "draft", Some(2), Some(5)).unwrap();
        assert!(replace("雨停", "出门。", "局部").is_err());
        files.read_file(root, "draft", None, None).unwrap();
        for (start, end) in [
            ("重复", "出门。"),
            ("雨停", "重复"),
            ("雨停", "无此句"),
            ("出门。", "雨停"),
            ("雨停", "停了"),
            ("雨停", ""),
            ("", "出门。"),
        ] {
            assert!(replace(start, end, "局部").is_err());
        }
        assert!(replace("雨停", "了。", "雨停了。").is_err());
        assert_eq!(read(root, "draft").unwrap(), source);
        write("前文\n雨停了。\n人工修订\n她走出门。\n后文\n");
        assert!(replace("雨停", "出门。", "局部").is_err());
        assert!(read(root, "draft").unwrap().contains("人工修订"));
        files.read_file(root, "draft", None, None).unwrap();
        let change = replace("雨停", "出门。", "局部\n修订").unwrap();
        assert_eq!(change.first_line, 2);
        assert_eq!(read(root, "draft").unwrap(), "前文\n局部\n修订\n后文\n");
        std::fs::remove_file(base.join("draft")).unwrap();
        std::fs::remove_dir(base).unwrap();
    }

    #[test]
    fn editing_checks_versions_and_search_stays_in_project() {
        let base = std::env::temp_dir().join(format!("dogo-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&base).unwrap();
        let path = base.canonicalize().unwrap();
        let root = path.to_str().unwrap();
        let run = RunCancellation::default();
        let first = FileAccess::default();
        let second = FileAccess::default();
        let write = |content: &str| std::fs::write(base.join("sample"), content).unwrap();
        write("# 标题\n正文一\n正文二");
        first.read_file(root, "sample", Some(1), Some(1)).unwrap();
        assert!(!first.inspected(root, "sample"));
        first.read_file(root, "sample", None, None).unwrap();
        first.read_file(root, "sample", Some(2), Some(2)).unwrap();
        assert!(first.inspected(root, "sample"));
        assert!(!second.inspected(root, "sample"));
        write("old");
        assert!(!first.inspected(root, "sample"));
        assert!(first.write(root, "sample", "blind", &run).is_err());
        first.read_file(root, "sample", None, None).unwrap();
        second.read_file(root, "sample", None, None).unwrap();
        first
            .edit(root, "sample", "old", None, "new", &run)
            .unwrap();
        assert!(second.write(root, "sample", "collision", &run).is_err());
        write("manual");
        assert!(first.write(root, "sample", "stale", &run).is_err());
        assert_eq!(read(root, "sample").unwrap(), "manual");
        write("aaa");
        first.read_file(root, "sample", None, None).unwrap();
        assert!(first.edit(root, "sample", "aa", None, "x", &run).is_err());
        write(&"long\n".repeat(16000));
        let limited = search(root, "sample", "long", false, &run).unwrap();
        assert_eq!(limited["matches"].as_array().unwrap().len(), 50);
        assert_eq!(limited["truncated"], true);
        assert!(first.read_file(root, "sample", None, None).is_err());
        first.read_file(root, "sample", Some(12), Some(13)).unwrap();
        assert!(first.write(root, "sample", "short", &run).is_err());
        assert_eq!(std::fs::metadata(base.join("sample")).unwrap().len(), 80000);
        write("a\0binary");
        assert!(first.read_file(root, "sample", None, None).is_err());
        write("first\n第二排\n");
        std::fs::write(base.join(".secret"), "第二排").unwrap();
        std::fs::create_dir(base.join("vendor")).unwrap();
        std::fs::write(base.join("vendor/example"), "第二排").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(base.join("sample"), base.join("alias")).unwrap();
        let found = search(root, "", "第二排", false, &run).unwrap();
        assert_eq!(
            found["matches"],
            serde_json::json!([{"path":"sample","line":2,"text":"第二排"}])
        );
        assert!(search(root, "..", "", true, &run).is_err());
        assert_eq!(
            search(root, "sample", "第二排", false, &run).unwrap(),
            found
        );
        assert_eq!(
            search(root, "sample", "sam", true, &run).unwrap()["matches"],
            serde_json::json!([{"path":"sample"}])
        );
        for path in [
            ".secret",
            "alias",
            "../sample",
            "/sample",
            "vendor",
            "vendor/example",
        ] {
            assert!(search(root, path, "第二排", false, &run).is_err());
            assert!(search(root, path, "", true, &run).is_err());
        }
        assert_eq!(
            search(root, "", "", true, &run).unwrap()["matches"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn relocate_new_directories_and_remove_checked_text() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&base).unwrap();
        let root = base.to_str().unwrap();
        let files = FileAccess::default();
        let cancel = RunCancellation::default();
        files
            .write(root, "dir/new/file", "original", &cancel)
            .unwrap();
        assert!(
            FileAccess::default()
                .relocate(root, "dir/new/file", None, &cancel)
                .is_err()
        );
        assert!(
            files
                .relocate(root, "dir/new/file", Some("../outside"), &cancel)
                .is_err()
        );
        files
            .relocate(root, "dir/new/file", Some("a/b/moved"), &cancel)
            .unwrap();
        assert!(!base.join("dir/new/file").exists());
        assert_eq!(read(root, "a/b/moved").unwrap(), "original");
        files.write(root, "existing", "user", &cancel).unwrap();
        assert!(
            files
                .relocate(root, "a/b/moved", Some("existing"), &cancel)
                .is_err()
        );
        std::fs::write(base.join("a/b/moved"), "external").unwrap();
        assert!(files.relocate(root, "a/b/moved", None, &cancel).is_err());
        files.read_file(root, "a/b/moved", None, None).unwrap();
        files.relocate(root, "a/b/moved", None, &cancel).unwrap();
        assert!(!base.join("a/b/moved").exists());
        assert_eq!(read(root, "existing").unwrap(), "user");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn cancelled_write_preserves_original_and_discards_staged_file() {
        let path =
            std::env::temp_dir().join(format!("dogo-cancelled-write-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let root = path.canonicalize().unwrap();
        let root = root.to_str().unwrap();
        let cancel = RunCancellation::default();
        let files = FileAccess::default();
        files.write(root, "note", "original", &cancel).unwrap();
        cancel.cancel();
        assert_eq!(
            files
                .write(root, "note", "changed", &cancel)
                .unwrap_err()
                .kind(),
            ErrorKind::Interrupted
        );
        assert_eq!(read(root, "note").unwrap(), "original");
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
        std::fs::remove_file(path.join("note")).unwrap();
        std::fs::remove_dir(path).unwrap();
    }
}
