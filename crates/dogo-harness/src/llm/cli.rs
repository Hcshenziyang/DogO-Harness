//! 本机 CLI 只接收文本。模型 ID 单独传参，用户消息不进入命令行。
use crate::config::ModelChoice;
use dogo_ai::{Completion, Message, assistant_text};
use serde_json::{Value, json};
use std::{env, path::PathBuf, time::Duration};

mod process;
use process::{Output, Process};

struct Adapter {
    id: &'static str,
    label: &'static str,
    key: &'static str,
    /// 未配置路径时提示的基础命令，如 codebuddy。
    program: &'static str,
    /// 登录命令的附加参数，如 grok 的 login。
    login_args: &'static [&'static str],
    /// 支持选择模型的 CLI 在此声明如何从帮助中读取 ID。
    parse_models: Option<fn(&str) -> Vec<String>>,
}

const CLIENTS: [Adapter; 2] = [
    Adapter {
        id: "cli/workbuddy",
        label: "WorkBuddy",
        key: "DOGO_WORKBUDDY_CLI",
        program: "codebuddy",
        login_args: &[],
        parse_models: Some(workbuddy_models),
    },
    Adapter {
        id: "cli/grok",
        label: "Grok",
        key: "DOGO_GROK_CLI",
        program: "grok",
        login_args: &["login"],
        parse_models: None,
    },
];

// 模型名只作为 --model 的单个值传递，不能解释成另一个选项。
fn valid_model(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+:/".contains(&b))
}

fn workbuddy_models(help: &str) -> Vec<String> {
    // --help 里还有其他选项的候选项，只读取 --model 这一段，允许帮助文本折行。
    let mut lines = help.lines().map(str::trim);
    let Some(first) = lines.find(|line| line.split_whitespace().next() == Some("--model")) else {
        return Vec::new();
    };
    let description = std::iter::once(first)
        .chain(lines.take_while(|line| !line.starts_with('-')))
        .collect::<Vec<_>>()
        .join(" ");
    let Some((list, _)) = description
        .split_once("Currently supported:")
        .and_then(|(_, s)| s.trim_start().strip_prefix('('))
        .and_then(|s| s.split_once(')'))
    else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    list.split(',')
        .map(str::trim)
        .filter(|id| valid_model(id) && seen.insert(*id))
        .take(256)
        .map(str::to_owned)
        .collect()
}

fn executable(key: &str) -> Option<PathBuf> {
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

/// 设置面板按来源渲染命令行助手所需的元数据。接入新 CLI 只需扩展 CLIENTS。
#[derive(serde::Serialize)]
pub(crate) struct CliSource {
    pub id: String,
    pub name: String,
    pub key: String,
    pub path: String,
    pub login: String,
    pub configured: bool,
}

pub(crate) fn sources() -> Vec<CliSource> {
    CLIENTS
        .iter()
        .map(|adapter| {
            let path = executable(adapter.key)
                .map(|program| program.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut login: Vec<String> = Vec::new();
            if path.is_empty() {
                login.push(adapter.program.to_owned());
            } else {
                login.push(format!("'{}'", path.replace('\'', "'\\''")));
            }
            login.extend(adapter.login_args.iter().map(|arg| arg.to_string()));
            CliSource {
                id: format!("cli:{}", adapter.id.trim_start_matches("cli/")),
                name: format!("{} CLI", adapter.label),
                key: adapter.key.to_owned(),
                configured: !path.is_empty(),
                login: login.join(" "),
                path,
            }
        })
        .collect()
}

pub(super) async fn choices() -> Vec<ModelChoice> {
    let mut choices = Vec::new();
    for adapter in CLIENTS {
        let Some(program) = executable(adapter.key) else {
            continue;
        };
        // 来源名称同时用于设置面板和模型选择器，每个命令行助手独立披露模型。
        let source = format!("{} CLI", adapter.label);
        let source_id = format!("cli:{}", adapter.id.trim_start_matches("cli/"));
        let entry = |id: String, name: &str| ModelChoice {
            label: format!("{} · {name}", adapter.label),
            id,
            name: name.to_owned(),
            source: source.clone(),
            source_id: source_id.clone(),
        };
        choices.push(entry(adapter.id.into(), "默认"));
        // 不登录、不试调模型。帮助缺失、格式变化或超时都保留原有默认入口。
        let Some(parse) = adapter.parse_models else {
            continue;
        };
        let Ok(mut process) = Process::new(&program) else {
            continue;
        };
        process.command.arg("--help").env("NO_COLOR", "1");
        let Ok(output) = process.run(None, Duration::from_secs(3), 128 * 1024).await else {
            continue;
        };
        if !output.success {
            continue;
        }
        let help = String::from_utf8_lossy(&output.stdout);
        for name in parse(&help) {
            choices.push(entry(format!("{}/{name}", adapter.id), &name));
        }
    }
    choices
}

/// 已保存的助手仍按指定 ID 调用，更新 CLI 后即使帮助列表发生变化也不暗中换回默认。
fn resolve(reference: &str) -> Option<(&'static Adapter, Option<&str>)> {
    for adapter in &CLIENTS {
        if reference == adapter.id {
            return Some((adapter, None));
        }
        if adapter.parse_models.is_some()
            && let Some(name) = reference
                .strip_prefix(adapter.id)
                .and_then(|s| s.strip_prefix('/'))
            && valid_model(name)
        {
            return Some((adapter, Some(name)));
        }
    }
    None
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

/// 只返回可公开的错误类别。结果、stderr 都可能包含授权信息、路径和提问原文。
fn failure_reason(data: &Value, stderr: &[u8]) -> &'static str {
    let diagnostics = [
        data["error"]["code"].as_str(),
        data["error"]["message"].as_str(),
        data["error"].as_str(),
        data["message"].as_str(),
        data["result"].as_str(),
        data["subtype"].as_str(),
        std::str::from_utf8(stderr).ok(),
    ];
    for text in diagnostics.into_iter().flatten() {
        let text = text.to_ascii_lowercase();
        let has = |patterns: &[&str]| patterns.iter().any(|pattern| text.contains(pattern));
        if has(&[
            "not signed in",
            "not logged in",
            "authentication",
            "unauthorized",
            "未登录",
            "登录失效",
        ]) {
            return "登录失效或尚未登录，请在终端运行 codebuddy 重新登录。";
        }
        if has(&["quota", "insufficient balance", "额度", "余额不足"]) {
            return "额度不足，请检查账号额度或更换模型。";
        }
        if has(&[
            "invalid model",
            "model not found",
            "model_not_found",
            "model unavailable",
            "unsupported model",
            "forbidden",
            "access denied",
            "模型不可用",
            "模型不存在",
            "不支持该模型",
            "无权",
            "没有权限",
        ]) {
            return "所选模型不可用，请检查模型名称或切换模型。";
        }
    }
    "调用失败，请在终端运行 codebuddy 检查错误或更换模型。"
}

fn decode(model: &str, output: Output) -> dogo_ai::Result<Completion> {
    let data: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let grok = model == "cli/grok";
    // WorkBuddy 也会返回完整事件数组，只信任末尾的结果或错误，避免误用中间消息。
    let data = match &data {
        Value::Array(events) if !grok => events
            .last()
            .filter(|event| event["type"] == "result" || event["type"] == "error")
            .unwrap_or(&Value::Null),
        value => value,
    };
    let reply = data[if grok { "text" } else { "result" }]
        .as_str()
        .unwrap_or_default();
    let failed = !output.success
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
        if grok {
            return Err("Grok CLI 未完成，请在终端用 grok login 检查登录、额度及版本。".into());
        }
        let id = model.strip_prefix("cli/workbuddy/").unwrap_or("默认");
        let reason = failure_reason(data, &output.stderr);
        return Err(format!("WorkBuddy（{id}）{reason}").into());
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
) -> Result<Completion, dogo_ai::Error> {
    let (adapter, selected) = resolve(model).ok_or("本机 CLI 模型标识无效")?;
    let program =
        executable(adapter.key).ok_or("本机 CLI 尚未配置或路径无效，请在设置中检查命令行助手")?;
    let text = prompt(rules, input);
    let mut process = Process::new(&program)?;
    let cmd = &mut process.command;
    if let Some(id) = selected {
        cmd.args(["--model", id]);
    }
    cmd.args([
        "--output-format",
        "json",
        "--max-turns",
        "1",
        "--permission-mode",
        "dontAsk",
    ]);
    let stdin = if model == "cli/grok" {
        std::fs::write(process.cwd.join("input.txt"), &text)?;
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
        ]);
        None
    } else {
        cmd.args([
            "--tools",
            "",
            "--strict-mcp-config",
            "--setting-sources",
            "user",
            "--no-session-persistence",
            "-p",
        ]);
        Some(text.as_str())
    };
    let output = process
        .run(stdin, Duration::from_secs(120), 4 * 1024 * 1024)
        .await?;
    decode(model, output)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(success: bool, bytes: &[u8]) -> Output {
        Output {
            success,
            stdout: bytes.to_vec(),
            stderr: Vec::new(),
        }
    }

    #[test]
    fn only_model_ids_from_the_model_option_are_listed() {
        let help = "  --tools <names> Currently supported: (bash)\n  --model <model> Model ID. Currently supported: (hy4std, glm-5.4,\n  vendor/deepseek-v4.1, hy4std, --tools, bad id, bad;flag)\n --other (x)";
        assert_eq!(
            workbuddy_models(help),
            ["hy4std", "glm-5.4", "vendor/deepseek-v4.1"]
        );
        assert!(workbuddy_models("--model <model>\n --other Currently supported: (no)").is_empty());
        assert!(workbuddy_models("--model <model> Currently supported: (incomplete").is_empty());
        assert!(workbuddy_models("--model-name <name> Currently supported: (wrong)").is_empty());
    }

    #[test]
    fn explicit_selection_is_a_single_value_and_never_changes_the_executable() {
        assert_eq!(resolve("cli/workbuddy").unwrap().1, None);
        assert_eq!(
            resolve("cli/workbuddy/vendor/foo").unwrap().1,
            Some("vendor/foo")
        );
        assert_eq!(resolve("cli/grok").unwrap().1, None);
        for invalid in [
            "cli/workbuddy/",
            "cli/workbuddy/--tools",
            "cli/workbuddy/foo bar",
            "cli/workbuddyX/name",
            "cli/grok/foo",
            "cli/other",
        ] {
            assert!(resolve(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn structured_results_only() {
        let failed = response(true, br#"{"result":"not logged in","is_error":true}"#);
        assert!(
            decode("cli/workbuddy", failed)
                .err()
                .unwrap()
                .to_string()
                .contains("登录")
        );
        let mut denied = response(false, b"");
        denied.stderr = b"model not found, secret".to_vec();
        let message = decode("cli/workbuddy/foo", denied)
            .err()
            .unwrap()
            .to_string();
        assert!(
            message.contains("foo") && message.contains("不可用") && !message.contains("secret")
        );
        assert!(decode("cli/grok", response(false, br#"{"text":"bad"}"#)).is_err());
        assert!(
            decode(
                "cli/grok",
                response(true, br#"{"text":"ok","stopReason":"EndTurn"}"#)
            )
            .is_ok()
        );
        assert!(
            decode(
                "cli/workbuddy",
                response(true, br#"{"result":"ok","is_error":false}"#)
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

    #[test]
    fn workbuddy_uses_only_terminal_result() {
        let events = br#"[{"type":"message","role":"user","content":"hello"},{"type":"reasoning"},{"type":"message","role":"assistant","content":"partial"},{"type":"result","subtype":"success","is_error":false,"result":"done","usage":{"output_tokens":7}}]"#;
        let reply = decode("cli/workbuddy", response(true, events)).unwrap();
        assert_eq!(reply.items.len(), 1);
        assert_eq!(reply.items[0]["content"], "done");
        assert_eq!(reply.usage["output_tokens"], 7);
        assert!(decode("cli/workbuddy", response(false, events)).is_err());
        for invalid in [
            r#"[]"#,
            r#"[{"type":"message","result":"partial"}]"#,
            r#"[{"type":"result","result":"old"},{"type":"error","message":"failed"}]"#,
            r#"[{"type":"result","result":"failed","is_error":true}]"#,
        ] {
            assert!(decode("cli/workbuddy/foo", response(true, invalid.as_bytes())).is_err());
        }
    }

    #[tokio::test]
    #[ignore = "需要已登录的 DOGO_WORKBUDDY_CLI，会发起真实模型请求"]
    async fn live_workbuddy_reply() {
        let reply = infer(
            "cli/workbuddy",
            "",
            &[json!({"role":"user","content":"请只回复 DOGO_OK"})],
        )
        .await
        .unwrap();
        assert_eq!(
            reply.items[0]["content"].as_str().unwrap().trim(),
            "DOGO_OK"
        );
        assert!(reply.usage["output_tokens"].as_u64().unwrap_or(0) > 0);
    }
}
