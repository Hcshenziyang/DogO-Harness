//! 本地命令行助手只接收文本。固定程序、固定参数，绝不把用户消息当作 shell 命令。
use super::{Completion, Message, ModelChoice};
use crate::conversation::assistant_text;
use serde_json::{Value, json};
use std::{env, error::Error, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

const CLIENTS: [(&str, &str, &str); 2] = [
    (
        "cli/workbuddy",
        "WorkBuddy · CodeBuddy CLI",
        "DOGO_WORKBUDDY_CLI",
    ),
    ("cli/grok", "Grok · 本机 CLI", "DOGO_GROK_CLI"),
];

fn executable(key: &str) -> Option<PathBuf> {
    if env::args().nth(1).as_deref() != Some("--stdio") {
        return None;
    }
    let file = PathBuf::from(env::var_os(key)?);
    if !file.is_absolute() || !file.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(file)
}

pub(super) fn choices() -> impl Iterator<Item = ModelChoice> {
    CLIENTS
        .into_iter()
        .filter(|(_, _, key)| executable(key).is_some())
        .map(|(id, label, _)| ModelChoice {
            id: id.into(),
            label: label.into(),
        })
}

fn prompt(rules: &str, input: &[Message]) -> String {
    let messages: Vec<_> = input
        .iter()
        .filter_map(|item| {
            if item["role"] == "user" {
                Some(json!({"role":"user","content":item["content"].as_str()?}))
            } else {
                assistant_text(item).map(|s| json!({"role":"assistant","content":s}))
            }
        })
        .collect();
    format!(
        "请遵循助手指令，结合下列对话回答最后一个用户问题。只返回答复，不执行工具。\n{}",
        json!({"instructions":rules,"messages":messages})
    )
}

fn decode(model: &str, success: bool, bytes: &[u8]) -> Result<Completion, Box<dyn Error>> {
    let data: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let grok = model == "cli/grok";
    let reply = data[if grok { "text" } else { "result" }]
        .as_str()
        .unwrap_or_default();
    let failed = !success
        || data["type"] == "error"
        || data["is_error"] == true
        || data
            .get("error")
            .is_some_and(|e| !e.is_null() && e != false)
        || data["subtype"]
            .as_str()
            .is_some_and(|s| s.starts_with("error"))
        || data["stopReason"]
            .as_str()
            .is_some_and(|s| !matches!(s, "EndTurn" | "end_turn" | "Stop" | "stop"))
        || reply.trim().is_empty();
    if failed {
        // 标准错误有时包含账号、环境或请求内容，禁止将原文写进任务历史。
        let msg = if grok {
            "Grok CLI 未完成，请在终端用 grok login 检查登录、额度及版本。"
        } else {
            "WorkBuddy CLI 未完成，请在终端启动 codebuddy 检查登录、额度及版本。"
        };
        return Err(msg.into());
    }
    Ok(Completion::new(
        vec![json!({"type":"message","role":"assistant","content":reply})],
        &data["usage"],
    ))
}

pub(super) async fn infer(
    model: &str,
    rules: &str,
    input: &[Message],
) -> Result<Completion, Box<dyn Error>> {
    let program = CLIENTS
        .iter()
        .find(|(id, _, _)| *id == model)
        .and_then(|(_, _, k)| executable(k))
        .ok_or("本机 CLI 尚未配置或路径无效，请在设置中检查命令行助手")?;
    let text = prompt(rules, input);
    let path = env::join_paths(
        std::iter::once(program.parent().unwrap().to_owned())
            .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    let cwd = env::temp_dir().join(format!("dogo-cli-{}", uuid::Uuid::new_v4()));
    let mut dir = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(&cwd)?;
    let _scratch = Scratch(cwd.clone());
    let mut cmd = Command::new(program);
    cmd.current_dir(&cwd).env_clear().env("PATH", path);
    for key in [
        "HOME",
        "USER",
        "LANG",
        "TMPDIR",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
    ] {
        if let Some(v) = env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.args([
        "--output-format",
        "json",
        "--max-turns",
        "1",
        "--permission-mode",
        "dontAsk",
    ]);
    if model == "cli/grok" {
        std::fs::write(cwd.join("input.txt"), &text)?;
        cmd.args([
            "--no-memory",
            "--no-subagents",
            "--disable-web-search",
            "--tools",
            // 当前 Grok 对未知的工具名（包括 none）会回退为全量。只列已关闭的搜索，
            // 再显式移除搜索与 MCP 分发工具，避免默认工具集生效。
            "web_search",
            "--disallowed-tools",
            "web_search,web_fetch,search_tool,use_tool",
            "--prompt-file",
            "input.txt",
        ])
        .stdin(Stdio::null());
    } else {
        cmd.args([
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "user",
            "--no-session-persistence",
            "-p",
        ])
        .stdin(Stdio::piped());
    }
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    #[cfg(unix)]
    let _group =
        crate::tools::ProcessGroup(child.id().ok_or("无法取得 CLI 子进程号")? as libc::pid_t);
    let mut output = child.stdout.take().unwrap().take(4 * 1024 * 1024 + 1);
    let mut bytes = vec![];
    let status = tokio::time::timeout(Duration::from_secs(120), async {
        let write = async {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(text.as_bytes()).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        tokio::try_join!(write, output.read_to_end(&mut bytes))?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(std::io::Error::other("CLI 输出超过 4 MiB"));
        }
        child.wait().await
    })
    .await
    .map_err(|_| "命令行助手等待超时，已结束进程")??;
    decode(model, status.success(), &bytes)
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_results_only() {
        assert!(
            decode(
                "cli/workbuddy",
                true,
                br#"{"result":"not logged in","is_error":true}"#
            )
            .is_err()
        );
        assert!(decode("cli/grok", false, br#"{"text":"bad"}"#).is_err());
        assert!(decode("cli/grok", true, br#"{"text":"ok","stopReason":"EndTurn"}"#).is_ok());
        assert!(
            decode(
                "cli/workbuddy",
                true,
                br#"{"result":"ok","is_error":false}"#
            )
            .is_ok()
        );
        assert!(
            !prompt(
                "rules",
                &[json!({"type":"function_call_output","output":"private"})]
            )
            .contains("private")
        );
    }
}
