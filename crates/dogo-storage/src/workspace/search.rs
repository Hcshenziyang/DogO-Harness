//! 有界目录检索。目录数、文件大小与返回条目分别受限。
use super::*;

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
pub fn search(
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
