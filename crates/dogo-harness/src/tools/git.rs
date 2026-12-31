//! 仅对明确绑定的本地 Git 工作树执行固定的只读查询，不接受命令字符串或仓库路径。
use crate::{cancellation::RunCancellation, workspace};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) const GIT_ERROR: &str = "本地 Git 基准不可用，请检查仓库、分支或提交编号";
// 只接受仓库根。关联工作树的 gitdir 还需反向指回本目录，不接受任意外部 gitdir。
pub(crate) fn check_repo(root: &str) -> Result<(), String> {
    let root_dir = workspace::document_directory(root, "").map_err(|_| GIT_ERROR)?;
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
pub(crate) fn git(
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
            "--no-pager",
            "--git-dir=.git",
            "--work-tree=.",
            "-c",
            "log.showSignature=false",
            "-c",
            "status.submoduleSummary=false",
            "-c",
            "submodule.recurse=false",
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
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| GIT_ERROR)?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().unwrap();
    std::thread::scope(|scope| {
        let writer = stdin.map(|mut stdin| scope.spawn(move || stdin.write_all(input)));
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
            return Err("Git 结果过大，请缩小查询范围".into());
        }
        if !status.success() || writer.is_some_and(|writer| !matches!(writer.join(), Ok(Ok(())))) {
            return Err(GIT_ERROR.into());
        }
        Ok(bytes)
    })
}

pub(crate) fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn resolve(
    root: &str,
    revision: &str,
    cancel: &RunCancellation,
) -> Result<String, String> {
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
        || revision.starts_with("refs/remotes/")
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
    Ok(hash.to_owned())
}

/// 只接受工具声明中的查询。Git 参数、仓库根及输出上限均由宿主决定。
#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    Status,
    Base,
    History,
    Staged,
    Unstaged,
    Diff,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    operation: Operation,
    revision: Option<String>,
    path: Option<String>,
    limit: Option<usize>,
}

const MAX_REPORT: usize = 64 * 1024;

fn text(root: &str, args: &[&str], cancel: &RunCancellation) -> Result<String, String> {
    String::from_utf8(git(root, args, &[], MAX_REPORT, cancel)?)
        .map_err(|_| "Git 查询结果不是有效的 UTF-8 文本".into())
}

/// 工作树比较可能加载仓库配置的外部 clean/process 过滤器。仅允许无此执行依赖的查询。
fn check_filters(root: &str, cancel: &RunCancellation) -> Result<(), String> {
    let keys = text(
        root,
        &["config", "--includes", "--name-only", "--null", "--list"],
        cancel,
    )?;
    if keys.split('\0').any(|key| {
        key.starts_with("filter.") && (key.ends_with(".clean") || key.ends_with(".process"))
    }) {
        return Err("工作区配置了外部 Git 过滤器，无法安全读取当前工作树状态".into());
    }
    Ok(())
}

/// 未能比较工作树并不意味着它没有 Git 基准。状态不可用时只报告可单独查证的引用。
pub(crate) fn summary(root: &str, cancel: &RunCancellation, allow: impl Fn(&str) -> bool) -> Value {
    if check_repo(root).is_err() {
        return json!({"git":false});
    }
    status(root,cancel,false,allow).unwrap_or_else(|_| {
        let branch = text(root,&["symbolic-ref","--short","HEAD"],cancel).ok();
        let head = resolve(root, "HEAD", cancel).ok();
        json!({"git":true,"branch":branch.as_deref().map(str::trim_end),"head":head,"status_unavailable":true})
    })
}

/// 不解析人类显示格式。分支、HEAD 和文件状态来自同一次本地查询，未跟踪文件不读取正文。
fn status(
    root: &str,
    cancel: &RunCancellation,
    details: bool,
    allow: impl Fn(&str) -> bool,
) -> Result<Value, String> {
    check_filters(root, cancel)?;
    let data = git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--no-ahead-behind",
            "--no-renames",
            "-z",
            "--ignore-submodules=all",
            "--untracked-files=all",
            "--",
        ],
        &[],
        2 * 1024 * 1024,
        cancel,
    )?;
    let mut head = None;
    let mut branch = None;
    let mut files = vec![];
    let mut staged = 0;
    let mut unstaged = 0;
    let mut untracked = 0;
    let mut conflicts = 0;
    let mut truncated = false;
    for row in data.split(|b| *b == 0).filter(|row| !row.is_empty()) {
        let Ok(row) = std::str::from_utf8(row) else {
            truncated = true;
            continue;
        };
        if let Some(value) = row.strip_prefix("# branch.oid ") {
            head = oid(value).then_some(value);
            continue;
        }
        if let Some(value) = row.strip_prefix("# branch.head ") {
            branch = (value != "(detached)").then_some(value);
            continue;
        }
        if row.starts_with('#') {
            continue;
        }
        let (xy, path) = if let Some(path) = row.strip_prefix("? ") {
            ("??", path)
        } else {
            let fields = if row.starts_with("1 ") {
                9
            } else if row.starts_with("u ") {
                11
            } else {
                return Err(GIT_ERROR.into());
            };
            let mut parts = row.splitn(fields, ' ');
            let xy = parts
                .nth(1)
                .filter(|s| s.len() == 2 && s.is_ascii())
                .ok_or(GIT_ERROR)?;
            (xy, parts.nth(fields - 3).ok_or(GIT_ERROR)?)
        };
        if !super::workspace_source::in_scope(&[], path) || !allow(path) {
            truncated = true;
            continue;
        }
        if xy == "??" {
            untracked += 1;
        } else if row.starts_with("u ") {
            conflicts += 1;
        } else {
            staged += usize::from(!xy.starts_with('.'));
            unstaged += usize::from(!xy.ends_with('.'));
        }
        if details {
            if files.len() < 64 {
                files.push(json!({"path":path,"xy":xy}));
            } else {
                truncated = true;
            }
        }
    }
    let mut view = json!({"git":true,"branch":branch,"head":head,"staged":staged,"unstaged":unstaged,"untracked":untracked,
        "conflicts":conflicts,"truncated":truncated});
    if details {
        view["files"] = Value::Array(files);
    }
    Ok(view)
}

impl Query {
    pub(super) fn run(
        &self,
        root: &str,
        cancel: &RunCancellation,
        allow: impl Fn(&str) -> bool,
    ) -> Result<Value, String> {
        use Operation::*;
        let op = self.operation;
        if (self.revision.is_some() && !matches!(op, History | Base | Diff))
            || (self.path.is_some() && matches!(op, Status | Base))
            || (self.limit.is_some() && op != History)
            || self.limit.is_some_and(|n| !(1..=20).contains(&n))
        {
            return Err("查询参数不适用于本次 Git 操作".into());
        }
        let path_allowed = |path: &str| {
            super::workspace_source::in_scope(&[], path)
                && workspace::normalized_file(path).is_ok_and(|normalized| normalized == path)
                && allow(path)
        };
        if self.path.as_deref().is_some_and(|p| !path_allowed(p)) {
            return Err("Git 查询路径不在读取范围内".into());
        }
        if self.revision.is_none() {
            check_repo(root)?;
        }
        match op {
            Status => return status(root, cancel, true, allow),
            Unstaged => check_filters(root, cancel)?,
            _ => {} // resolve 在解析分支或提交前复核仓库。
        }
        let revision = self
            .revision
            .as_deref()
            .map(|r| resolve(root, r, cancel))
            .transpose()?;
        let revision = revision.as_deref();
        if op == History {
            let limit = format!("--max-count={}", self.limit.unwrap_or(8));
            let mut args = vec![
                "log",
                "--no-patch",
                "--no-notes",
                "--no-decorate",
                "--format=%H %cs %s",
                &limit,
                revision.unwrap_or("HEAD"),
                "--",
            ];
            args.extend(self.path.as_deref());
            return Ok(json!({"history":text(root,&args,cancel)?}));
        }
        if op == Base {
            let target = revision.ok_or("请指定本地基准分支或提交")?;
            let hash = text(root, &["merge-base", "HEAD", target], cancel)?;
            let hash = hash.trim_end();
            if !oid(hash) {
                return Err(GIT_ERROR.into());
            }
            return Ok(json!({"base":hash,"revision":target}));
        }
        let mut args = vec![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            "--ignore-submodules=all",
        ];
        match op {
            Staged => args.push("--cached"),
            Unstaged => {}
            Diff => args.extend([revision.ok_or("请指定要与 HEAD 对比的本地基准")?, "HEAD"]),
            _ => unreachable!(),
        }
        // 先筛选授权路径再取正文，避免目录参数或重命名带出未授权的其他文件。
        let mut names = args.clone();
        names.extend(["--name-only", "-z", "--"]);
        names.extend(self.path.as_deref());
        let changed = text(root, &names, cancel)?;
        let mut files = vec![];
        let mut truncated = false;
        for name in changed.split_terminator('\0') {
            if !path_allowed(name) {
                truncated = true;
                continue;
            }
            if files.len() >= 64 {
                return Err("差异超过 64 个文件，请按路径查询".into());
            }
            files.push(name);
        }
        let patch = if files.is_empty() {
            String::new()
        } else {
            args.push("--");
            args.extend(files.iter().copied());
            let patch = text(root, &args, cancel)?;
            if text(root, &names, cancel)? != changed {
                return Err("查询期间工作区发生变化，请重新核对".into());
            }
            patch
        };
        Ok(json!({"files":files,"diff":patch,"truncated":truncated}))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::tools::Isolation;
    use std::fs;

    fn run(root: &str, args: &[&str]) {
        let status = Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    #[test]
    fn fixed_queries_distinguish_both_diffs_and_filter_unapproved_paths() {
        let dir = Isolation::new().unwrap();
        let root = &dir.root;
        let path = Path::new(root).join("with spaces");
        let denied = Path::new(root).join("denied.txt");
        let index = Path::new(root).join(".git/index");
        run(root, &["init", "-q", "-b", "main", "--template="]);
        fs::write(&path, "base\n").unwrap();
        fs::write(&denied, "old\n").unwrap();
        run(root, &["add", "."]);
        run(root, &["commit", "--no-gpg-sign", "-qm", "first"]);
        fs::write(&path, "index\n").unwrap();
        run(root, &["add", "with spaces"]);
        fs::write(&path, "current\n").unwrap();
        fs::write(&denied, "PRIVATE\n").unwrap();
        fs::write(Path::new(root).join("new"), "new").unwrap();
        fs::write(Path::new(root).join(".env"), "WITHHELD").unwrap();
        // Git 已配置外部比较驱动也只应产生内建文本差异，不调用配置中的程序。
        fs::write(Path::new(root).join(".gitattributes"), "* diff=custom\n").unwrap();
        run(
            root,
            &["config", "diff.custom.command", "unavailable-external-diff"],
        );
        run(
            root,
            &["config", "diff.custom.textconv", "unavailable-textconv"],
        );
        run(
            root,
            &["config", "diff.external", "unavailable-external-diff"],
        );
        let before = fs::read(&index).unwrap();
        let cancel = RunCancellation::default();
        let query = |args: Value| -> Result<Value, String> {
            let q = serde_json::from_value::<Query>(args).map_err(|e| e.to_string())?;
            q.run(root, &cancel, |p| p != "denied.txt")
        };
        let view = query(json!({"operation":"status"})).unwrap();
        assert_eq!(view["branch"], "main");
        assert_eq!(view["staged"], 1);
        assert_eq!(view["unstaged"], 1);
        assert_eq!(view["untracked"], 1);
        assert_eq!(view["truncated"], true);
        assert!(!view.to_string().contains("denied.txt") && !view.to_string().contains(".env"));
        let result = query(json!({"operation":"staged","path":"with spaces"})).unwrap();
        assert!(result["diff"].as_str().unwrap().contains("+index"));
        let result = query(json!({"operation":"unstaged"})).unwrap();
        assert_eq!(result["files"], json!(["with spaces"]));
        assert!(result["diff"].as_str().unwrap().contains("+current"));
        assert!(!result.to_string().contains("PRIVATE"));
        assert_eq!(fs::read(&index).unwrap(), before);
        for args in [
            json!({"operation":"staged","path":"../unbound"}),
            json!({"operation":"unstaged","path":"denied.txt"}),
            json!({"operation":"history","path":".env"}),
            json!({"operation":"history","limit":21}),
            json!({"operation":"history","revision":"HEAD:with spaces"}),
            json!({"operation":"base","revision":"--all"}),
            json!({"operation":"status","root":"/"}),
            json!({"operation":"checkout"}),
        ] {
            assert!(query(args.clone()).is_err(), "{args}");
        }
        run(root, &["config", "filter.example.clean", "external"]);
        assert!(query(json!({"operation":"status"})).is_err());
        assert!(query(json!({"operation":"unstaged"})).is_err());
        let limited = summary(root, &cancel, |_| true);
        assert_eq!(limited["git"], true);
        assert_eq!(limited["branch"], "main");
        assert_eq!(limited["head"], view["head"]);
        assert_eq!(limited["status_unavailable"], true);
        assert!(limited.get("staged").is_none());
    }
}
