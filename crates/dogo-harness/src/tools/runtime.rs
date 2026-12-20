//! Isolated commands use a deny-by-default runtime. Never fall back to a host shell.
use tokio::process::Command;

#[cfg(target_os = "macos")]
pub(super) fn isolated(root: &str, program: &str) -> Result<Command, String> {
    const PROFILE: &str = r#"(version 1)
(deny default)
(import "dyld-support.sb")
(allow process-exec process-fork)
(allow signal (target self))
(allow sysctl-read)
(allow file-read-metadata (literal (param "PARENT")) (literal "/") (literal "/private") (literal "/private/var"))
(allow file-read* file-map-executable
    (subpath "/System") (subpath "/usr/bin") (subpath "/usr/sbin") (subpath "/usr/lib")
    (subpath "/usr/share") (subpath "/usr/libexec") (subpath "/bin") (subpath "/sbin")
    (subpath "/Library/Developer") (subpath "/Applications/Xcode.app")
    (subpath "/opt/homebrew/Cellar") (subpath "/opt/homebrew/opt") (subpath "/opt/homebrew/bin")
    (subpath "/private/var/db/dyld") (subpath "/private/var/db/timezone")
    (literal "/private/var/select/sh") (literal "/dev/null") (literal "/dev/urandom") (literal "/dev/random")
    (subpath (param "ROOT")))
(allow file-write* (subpath (param "ROOT")) (literal "/dev/null"))
"#;
    // ls -la 会 stat 当前目录的 .. 项。仅允许查询父目录自身元数据，不允许列出或读取其内容。
    let parent = std::path::Path::new(root)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or(root);
    let mut cmd = Command::new("/usr/bin/sandbox-exec");
    cmd.arg("-D")
        .arg(format!("ROOT={root}"))
        .arg("-D")
        .arg(format!("PARENT={parent}"))
        .arg("-p")
        .arg(PROFILE)
        .arg(program);
    Ok(cmd)
}

#[cfg(target_os = "linux")]
pub(super) fn isolated(root: &str, program: &str) -> Result<Command, String> {
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]);
    for path in ["/bin", "/usr", "/lib", "/lib64", "/sbin"] {
        if std::path::Path::new(path).exists() {
            cmd.args(["--ro-bind", path, path]);
        }
    }
    cmd.args(["--bind", root, root, "--chdir", root, "--", program]);
    Ok(cmd)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn isolated(_: &str, _: &str) -> Result<Command, String> {
    Err("当前平台没有可用的隔离执行环境".into())
}
