//! 从授权源目录或不可变 Git 提交取得文本基准。独立文件副本由工作区管理层持有。
//! Git 只读 tree 和原始 blob，避免 checkout、过滤器及用户仓库中的工作树注册。
use crate::{cancellation::RunCancellation, workspace};
use cap_std::fs::{MetadataExt, OpenOptions};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_FILE: usize = 2 * 1024 * 1024;
const MAX_TOTAL: usize = 16 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const TOO_LARGE: &str = "工作区超出文件或容量限制，请缩小 paths";
const CHANGED: &str = "获取基准时工作区或读取权限变化，请重新确认范围";
const INVALID: &str = "仅支持工作区内可访问的普通源文件或目录";
const GIT_ERROR: &str = "本地 Git 基准不可用，请检查仓库、分支或提交编号";

#[derive(Default)]
pub(super) struct Capture {
    pub(super) files: BTreeMap<String, String>,
    pub(super) commit: Option<String>,
    pub(super) skipped: usize,
}

// 与 search_files 的检索范围一致。隐藏项和依赖目录不进入样本，也不算采集缺失。
fn excluded(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target" | "node_modules" | "dist" | "build" | "vendor" | "__pycache__"
        )
}

fn visible(name: &str) -> bool {
    if name.is_empty()
        || excluded(name)
        || name.contains(['\\', ':'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let name = name.to_ascii_lowercase();
    !matches!(
        name.as_str(),
        "credentials"
            | "credentials.json"
            | "secrets"
            | "secrets.json"
            | "id_rsa"
            | "id_ed25519"
            | "id_dsa"
            | "id_ecdsa"
            | "providers.json"
            | "auth.json"
    ) && ![
        ".pem",
        ".key",
        ".pfx",
        ".p12",
        ".jks",
        ".keystore",
        ".env",
        ".sqlite",
        ".sqlite3",
        ".db",
    ]
    .iter()
    .any(|ext| name.ends_with(ext))
}

fn safe(path: &str) -> bool {
    path.len() <= 1024 && path.split('/').count() <= 24 && path.split('/').all(visible)
}

/// 调度模型可能把相对目录写成 ./src/，不把绝对路径或 ../ 解释成目录范围。
fn scope_path(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.strip_prefix("./").unwrap_or(path)
}

fn selected(paths: &[String], path: &str) -> bool {
    paths.is_empty()
        || paths.iter().any(|p| {
            let prefix = scope_path(p);
            prefix == "." || (!prefix.is_empty() && Path::new(path).starts_with(prefix))
        })
}

pub(super) fn in_scope(paths: &[String], path: &str) -> bool {
    safe(path) && selected(paths, path)
}

#[derive(Default)]
struct Budget {
    count: usize,
    bytes: usize,
}

impl Budget {
    fn reserve(&mut self, size: usize) -> Result<(), String> {
        self.count += 1;
        if self.count > MAX_FILES || size > MAX_FILE || size > MAX_TOTAL - self.bytes {
            return Err(TOO_LARGE.into());
        }
        self.bytes += size;
        Ok(())
    }
}

impl Capture {
    fn insert(&mut self, path: String, bytes: Vec<u8>) {
        if !bytes.contains(&0)
            && let Ok(text) = String::from_utf8(bytes)
        {
            self.files.insert(path, text);
        } else {
            self.skipped += 1;
        }
    }
}

pub(super) fn capture(
    root: &str,
    revision: Option<&str>,
    paths: &[String],
    cancel: &RunCancellation,
    allow: impl Fn(&str) -> bool,
) -> Result<Capture, String> {
    if paths.len() > 64
        || paths.iter().any(|p| {
            let p = scope_path(p);
            p != "." && !safe(p)
        })
    {
        return Err(INVALID.into());
    }
    if cancel.is_cancelled() {
        return Err(CHANGED.into());
    }
    let result = if let Some(rev) = revision {
        committed(root, rev, paths, cancel, &allow)?
    } else {
        let result = scan(root, paths, cancel, &allow)?;
        // 再校验整个范围，包含新增、删去、重命名和已读文件变化。
        let check = scan(root, paths, cancel, &allow)?;
        if result.files != check.files || result.skipped != check.skipped {
            return Err(CHANGED.into());
        }
        result
    };
    if cancel.is_cancelled() || result.files.keys().any(|p| !allow(p)) {
        return Err(CHANGED.into());
    }
    Ok(result)
}

/// 对目录逐层核对，不跟随链接。用单组件相对路径打开普通文件并核对实际文件身份。
fn scan(
    root: &str,
    paths: &[String],
    cancel: &RunCancellation,
    allow: &impl Fn(&str) -> bool,
) -> Result<Capture, String> {
    let mut result = Capture::default();
    let mut budget = Budget::default();
    let mut pending = vec![String::new()];
    let mut entries_left = MAX_FILES * 4;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    while let Some(prefix) = pending.pop() {
        let dir = workspace::document_directory(root, &prefix).map_err(|_| INVALID)?;
        for child in dir.entries().map_err(|_| INVALID)? {
            if cancel.is_cancelled() {
                return Err(CHANGED.into());
            }
            entries_left = entries_left.checked_sub(1).ok_or(TOO_LARGE)?;
            let child = child.map_err(|_| CHANGED)?;
            let Ok(name) = child.file_name().into_string() else {
                result.skipped += 1;
                continue;
            };
            let path = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let selected = selected(paths, &path);
            if excluded(&name)
                || (!selected
                    && !paths
                        .iter()
                        .any(|p| Path::new(scope_path(p)).starts_with(&path)))
            {
                continue;
            }
            if !safe(&path) {
                result.skipped += 1;
                continue;
            }
            let meta = dir.symlink_metadata(&name).map_err(|_| CHANGED)?;
            if meta.is_dir() {
                pending.push(path);
                continue;
            }
            if !selected || !meta.is_file() || meta.nlink() != 1 || !allow(&path) {
                result.skipped += 1;
                continue;
            }
            let size = usize::try_from(meta.len()).map_err(|_| TOO_LARGE)?;
            budget.reserve(size)?;
            let file = dir.open_with(&name, &options).map_err(|_| CHANGED)?;
            let actual = file.metadata().map_err(|_| CHANGED)?;
            if !actual.is_file()
                || actual.nlink() != 1
                || actual.dev() != meta.dev()
                || actual.ino() != meta.ino()
            {
                return Err(CHANGED.into());
            }
            let mut bytes = Vec::with_capacity(size);
            file.take(size as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| CHANGED)?;
            if bytes.len() != size {
                return Err(CHANGED.into());
            }
            result.insert(path, bytes);
        }
    }
    Ok(result)
}

// 只接受仓库根。关联工作树的 gitdir 还需反向指回本目录，不接受任意外部 gitdir。
pub(super) fn check_repo(root: &str) -> Result<(), String> {
    let root_dir = workspace::document_directory(root, "").map_err(|_| INVALID)?;
    let git = root_dir.symlink_metadata(".git").map_err(|_| GIT_ERROR)?;
    let common = if git.is_dir() {
        workspace::document_directory(root, ".git").map_err(|_| GIT_ERROR)?
    } else {
        let note = workspace::read(root, ".git").map_err(|_| GIT_ERROR)?;
        let metadata = note.trim_end().strip_prefix("gitdir: ").ok_or(GIT_ERROR)?;
        let parent = Path::new(metadata).parent().ok_or(GIT_ERROR)?;
        let main = parent.parent().and_then(Path::to_str).ok_or(GIT_ERROR)?;
        if !parent.ends_with("worktrees")
            || !Path::new(main).ends_with(".git")
            || workspace::read(metadata, "commondir")
                .map_err(|_| GIT_ERROR)?
                .trim_end()
                != "../.."
            || Path::new(
                workspace::read(metadata, "gitdir")
                    .map_err(|_| GIT_ERROR)?
                    .trim_end(),
            ) != Path::new(root).join(".git")
        {
            return Err(GIT_ERROR.into());
        }
        workspace::document_directory(main, "").map_err(|_| GIT_ERROR)?
    };
    if !common.symlink_metadata("objects").is_ok_and(|m| m.is_dir())
        || common.symlink_metadata("objects/info/alternates").is_ok()
    {
        return Err(GIT_ERROR.into());
    }
    Ok(())
}

/// 固定使用本机 Git 的只读子命令。无 shell、远端获取、外部过滤器或任意版本表达式。
fn git(
    root: &str,
    args: &[&str],
    input: &[u8],
    max: usize,
    cancel: &RunCancellation,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir(root)
        .args([
            "--git-dir=.git",
            "--no-replace-objects",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
        ])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| GIT_ERROR)?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let reader = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(max as u64 + 1).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(bytes)
        });
        let start = Instant::now();
        let status = loop {
            if let Ok(Some(status)) = child.try_wait() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(12) || cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GIT_ERROR.into());
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let bytes = reader
            .join()
            .map_err(|_| GIT_ERROR)?
            .map_err(|_| GIT_ERROR)?;
        if bytes.len() > max {
            return Err(TOO_LARGE.into());
        }
        if !status.success() || !matches!(writer.join(), Ok(Ok(()))) {
            return Err(GIT_ERROR.into());
        }
        Ok(bytes)
    })
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn committed(
    root: &str,
    revision: &str,
    paths: &[String],
    cancel: &RunCancellation,
    allow: &impl Fn(&str) -> bool,
) -> Result<Capture, String> {
    check_repo(root)?;
    if revision.is_empty()
        || revision.len() > 256
        || revision.starts_with('-')
        || revision.contains("..")
        || !revision
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))
    {
        return Err(GIT_ERROR.into());
    }
    let reference = if revision == "HEAD"
        || revision.starts_with("refs/heads/")
        || ((7..=64).contains(&revision.len()) && revision.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        revision.to_owned()
    } else {
        format!("refs/heads/{revision}")
    };
    let resolved = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ],
        &[],
        128,
        cancel,
    )?;
    let hash = std::str::from_utf8(&resolved)
        .map_err(|_| GIT_ERROR)?
        .trim_end();
    if !oid(hash) {
        return Err(GIT_ERROR.into());
    }
    let mut args = vec!["ls-tree", "-rz", hash, "--"];
    if !paths.iter().any(|p| scope_path(p) == ".") {
        args.extend(paths.iter().map(|p| scope_path(p)));
    }
    let tree = git(root, &args, &[], 4 * 1024 * 1024, cancel)?;
    let mut result = Capture {
        commit: Some(hash.to_owned()),
        ..Capture::default()
    };
    let mut budget = Budget::default();
    let mut requests = String::new();
    let mut files = Vec::new();
    for line in tree.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let Ok(line) = std::str::from_utf8(line) else {
            result.skipped += 1;
            continue;
        };
        let (header, path) = line.split_once('\t').ok_or(GIT_ERROR)?;
        if path.split('/').any(excluded) || !selected(paths, path) {
            continue;
        }
        let fields = header.split_ascii_whitespace().collect::<Vec<_>>();
        let [mode, "blob", id] = fields.as_slice() else {
            result.skipped += 1;
            continue;
        };
        if !matches!(*mode, "100644" | "100755") || !safe(path) || !allow(path) {
            result.skipped += 1;
            continue;
        }
        if !oid(id) {
            return Err(GIT_ERROR.into());
        }
        if files.len() == MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        requests.push_str(id);
        requests.push('\n');
        files.push((path, *id));
    }
    if files.is_empty() {
        return Ok(result);
    }
    // 授权过滤后才读取 blob 大小。任何超限、对象缺失或类型异常都拒绝整份基准。
    let sizes = git(
        root,
        &["cat-file", "--batch-check"],
        requests.as_bytes(),
        files.len() * 96,
        cancel,
    )?;
    let mut lines = std::str::from_utf8(&sizes).map_err(|_| GIT_ERROR)?.lines();
    let mut lengths = Vec::with_capacity(files.len());
    for (path, id) in &files {
        let size = lines
            .next()
            .and_then(|v| v.strip_prefix(&format!("{id} blob ")))
            .and_then(|v| v.parse().ok())
            .ok_or(GIT_ERROR)?;
        budget.reserve(size)?;
        if !allow(path) {
            return Err(CHANGED.into());
        }
        lengths.push(size);
    }
    // 只加载已经过授权、路径和容量检查的对象。按 Git 的字节长度协议分隔正文。
    let blobs = git(
        root,
        &["cat-file", "--batch"],
        requests.as_bytes(),
        budget.bytes + files.len() * 96,
        cancel,
    )?;
    let mut rest = blobs.as_slice();
    for ((path, id), size) in files.into_iter().zip(lengths) {
        let header = format!("{id} blob {size}\n");
        let (content, tail) = rest
            .strip_prefix(header.as_bytes())
            .and_then(|v| v.split_at_checked(size))
            .ok_or(GIT_ERROR)?;
        rest = tail.strip_prefix(b"\n").ok_or(GIT_ERROR)?;
        result.insert(path.to_owned(), content.to_vec());
    }
    if !rest.is_empty() {
        return Err(GIT_ERROR.into());
    }
    Ok(result)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tools::Isolation;
    use std::{
        cell::Cell,
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    #[test]
    fn source_scope_honors_permissions_links_and_private_names() {
        let dir = Isolation::new().unwrap();
        let root = Path::new(&dir.root);
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a"), "one").unwrap();
        fs::write(root.join("src/b"), "denied").unwrap();
        fs::write(root.join("src/.env"), "hidden").unwrap();
        fs::write(root.join("src/binary"), b"abc\0").unwrap();
        fs::write(root.join("extra"), "text").unwrap();
        symlink("../extra", root.join("src/link")).unwrap();
        fs::hard_link(root.join("extra"), root.join("src/hard")).unwrap();
        let cancel = RunCancellation::default();
        let selected = vec!["./src/".to_string()];
        let snap = capture(&dir.root, None, &selected, &cancel, |path| path != "src/b").unwrap();
        assert_eq!(snap.skipped, 4); // 拒绝项、二进制、两种链接；隐藏项和范围外文件不计。
        assert_eq!(
            snap.files,
            BTreeMap::from([("src/a".to_owned(), "one".to_owned())])
        );
        for path in [
            "../extra",
            "/",
            "/etc",
            "src/../extra",
            "src/b.key",
            "src/.git/config",
            "src/credentials.json",
        ] {
            assert!(!in_scope(&[], path));
            assert!(capture(&dir.root, None, &[path.to_owned()], &cancel, |_| true).is_err());
        }
        assert!(!in_scope(&selected, "src2/a"));
        assert!(in_scope(&selected, "src/a"));
        cancel.cancel();
        assert!(capture(&dir.root, None, &[], &cancel, |_| true).is_err());
    }

    #[test]
    fn changes_during_copy_and_oversize_are_rejected() {
        let dir = Isolation::new().unwrap();
        let path = Path::new(&dir.root).join("file");
        fs::write(&path, "one").unwrap();
        let cancel = RunCancellation::default();
        let first = Cell::new(true);
        let result = capture(&dir.root, None, &[], &cancel, |_| {
            if !first.replace(false) {
                fs::write(&path, "two").unwrap();
            }
            true
        });
        assert!(matches!(result, Err(reason) if reason == CHANGED));
        fs::write(&path, vec![b'x'; MAX_FILE + 1]).unwrap();
        assert!(
            matches!(capture(&dir.root, None, &[], &cancel, |_| true), Err(reason) if reason == TOO_LARGE)
        );
    }

    #[test]
    fn git_export_pins_revision_without_touching_index_refs_hooks_or_filters() {
        let dir = Isolation::new().unwrap();
        let root = Path::new(&dir.root);
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .current_dir(root)
                .args([
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "user.name=fixture",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}");
            output.stdout
        };
        run(&["init", "-q", "-b", "main"]);
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a.txt"), "committed\n").unwrap();
        fs::write(root.join("src/excluded.txt"), vec![b'x'; MAX_FILE + 1]).unwrap();
        fs::write(root.join("test.txt"), "extra").unwrap();
        fs::write(root.join(".gitattributes"), "*.txt filter=probe\n").unwrap();
        symlink("a.txt", root.join("src/link")).unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "fixture"]);
        run(&["branch", "base"]);
        let hash = String::from_utf8(run(&["rev-parse", "HEAD"])).unwrap();
        fs::write(root.join("src/a.txt"), "staged").unwrap();
        run(&["add", "src/a.txt"]);
        fs::write(root.join("src/a.txt"), "working").unwrap();
        fs::write(root.join("src/new.txt"), "new").unwrap();
        run(&["config", "filter.probe.smudge", "touch filter-ran; cat"]);
        let hook = root.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\ntouch hook-ran\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        let index = fs::read(root.join(".git/index")).unwrap();
        let before = run(&["worktree", "list", "--porcelain"]);
        let paths = vec!["./src/".to_owned()];
        let cancel = RunCancellation::default();
        // 被策略拒绝的文件超过单文件上限，不应访问正文或消耗容量。
        let allow = |path: &str| !path.ends_with("excluded.txt");
        let dirty = capture(&dir.root, None, &paths, &cancel, allow).unwrap();
        assert_eq!(dirty.files["src/a.txt"], "working");
        assert_eq!(dirty.files["src/new.txt"], "new");
        for rev in ["HEAD", "base", hash.trim()] {
            let snapshot = capture(&dir.root, Some(rev), &paths, &cancel, allow).unwrap();
            assert_eq!(snapshot.commit.as_deref(), Some(hash.trim()));
            assert_eq!(
                snapshot.files,
                BTreeMap::from([("src/a.txt".to_owned(), "committed\n".to_owned())])
            );
        }
        for rev in ["--help", "HEAD:test.txt", "HEAD^", "../bad"] {
            assert!(capture(&dir.root, Some(rev), &paths, &cancel, allow).is_err());
        }
        assert_eq!(index, fs::read(root.join(".git/index")).unwrap());
        assert_eq!(before, run(&["worktree", "list", "--porcelain"]));
        assert_eq!(
            fs::read_to_string(root.join("src/a.txt")).unwrap(),
            "working"
        );
        assert_eq!(fs::read_to_string(root.join("src/new.txt")).unwrap(), "new");
        assert!(!root.join("hook-ran").exists() && !root.join("filter-ran").exists());
    }
}
