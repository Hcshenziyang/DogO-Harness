//! 桌面端在提交时确定本轮模式。旧调用方不传模式，沿用原有授权规则。
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionMode {
    ReadOnly,
    Manual,
    Workspace,
    Full,
}

/// 只识别简单的单条命令。命中后仍必须使用系统沙箱，不允许退回宿主执行。
pub(super) fn routine(command: &str) -> bool {
    if !command
        .chars()
        .all(|c| c.is_alphanumeric() || " _./-+:,@%=".contains(c))
    {
        return false;
    }
    let mut words = command.split_ascii_whitespace();
    let program = words.next();
    if words
        .clone()
        .any(|s| s.starts_with('/') || s.split('/').any(|p| p == "..") || s.contains("=/"))
    {
        return false;
    }
    match program {
        Some(
            "ls" | "pwd" | "cat" | "head" | "tail" | "wc" | "grep" | "sort" | "cut" | "du" | "stat"
            | "file" | "diff" | "uname" | "which" | "echo",
        ) => !words.any(|s| {
            s.starts_with("-o") || s.starts_with("--output") || s.starts_with("--to-command")
        }),
        Some("rg") => !words.any(|s| s.starts_with("--pre") || s.starts_with("--hostname-bin")),
        Some("git") => {
            matches!(
                words.next(),
                Some("status" | "log" | "diff" | "show" | "ls-files" | "rev-parse" | "grep")
            ) && !words.any(|s| {
                s.starts_with("--output")
                    || s.starts_with("--exec")
                    || s.starts_with("--ext-diff")
                    || s.starts_with("--open-files-in-pager")
            })
        }
        Some("cargo") => {
            matches!(
                words.next(),
                Some("test" | "check" | "build" | "clippy" | "fmt")
            ) && !words.any(|s| s.starts_with("--config"))
        }
        Some("swift") => matches!(words.next(), Some("build" | "test")),
        Some("npm" | "pnpm" | "yarn") => {
            matches!(words.next(), Some("test" | "build" | "lint"))
                || matches!(
                    command
                        .split_ascii_whitespace()
                        .skip(1)
                        .collect::<Vec<_>>()
                        .as_slice(),
                    ["run", "test" | "build" | "lint"]
                )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routine_requires_simple_workspace_command() {
        for cmd in [
            "ls src",
            "git status",
            "rg -n foo src",
            "cargo test -p dogo-harness",
            "npm run build",
        ] {
            assert!(routine(cmd), "{cmd}");
        }
        for cmd in [
            "rm a",
            "cat ../a",
            "ls /etc",
            "cat a;rm b",
            "pwd\nrm a",
            "ls >x",
            "git push",
            "git reset --hard",
            "curl example.org",
            "rg --pre=sh foo",
            "sh -c pwd",
            "ls $(pwd)",
            "git diff --output=x",
        ] {
            assert!(!routine(cmd), "{cmd}");
        }
    }
}
