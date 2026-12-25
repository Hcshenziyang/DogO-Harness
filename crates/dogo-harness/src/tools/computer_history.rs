//! 只从驱动方法名判断读写。恢复时仅说明做过什么，桌面返回的内容不参与状态判断。
use super::{SqliteStore, computer};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

// Cua Driver 0.86 的 readOnlyHint。未知方法仍可正常调用，保守地当作有副作用。
const READS: &[&str] = &[
    "list_apps",
    "list_windows",
    "get_window_state",
    "verify_state",
    "clipboard_read",
    "get_desktop_state",
    "get_agent_cursor_state",
    "health_report",
    "get_config",
    "get_browser_state",
    "get_recording_state",
    "get_session",
    "list_sessions",
    "get_guide",
    "check_for_update",
    "parse_visual_regions",
];

const ACTIONS: &[&str] = &[
    "launch_app",
    "kill_app",
    "agent_display",
    "bring_to_front",
    "set_window_frame",
    "invoke_menu",
    "click",
    "drag",
    "type_text",
    "press_key",
    "set_value",
    "scroll",
    "clipboard_write",
    "set_agent_cursor",
    "check_permissions",
    "set_config",
    "browser_prepare",
    "browser_cdp",
    "start_recording",
    "stop_recording",
    "start_session",
    "end_session",
    "run_steps",
    "run_script",
    "install_extension",
];

pub(super) fn is_read(args: &Value) -> bool {
    args["name"].as_str().is_some_and(|s| READS.contains(&s))
        && args["arguments"].is_object()
        && args["arguments"].get("screenshot_out_file").is_none()
}

fn method(call: &Value) -> Option<&str> {
    let name = call["name"].as_str()?;
    if call["type"] != "function_call" {
        return None;
    }
    if name == "computer_call" {
        let args = serde_json::from_str::<Value>(call["arguments"].as_str().unwrap_or_default())
            .unwrap_or_default();
        // 拒绝将模型自拟的任意字符串提升为系统提示。
        return Some(
            READS
                .iter()
                .chain(ACTIONS)
                .copied()
                .find(|&s| args["name"] == s)
                .unwrap_or("computer_call"),
        );
    }
    (computer::NAMES.contains(&name) || name == "computer_tools").then_some(name)
}

/// 同一轮内按执行顺序匹配，允许模型在不同批次重用 call_id。
fn summary(calls: &[&Value], steps: &[Value], agent: i64) -> String {
    let mut statuses = HashMap::<_, VecDeque<_>>::new();
    for step in steps.iter().filter(|s| s["agent_id"] == agent) {
        if let (Some(name), Some(id)) = (step["name"].as_str(), step["call_id"].as_str()) {
            let status = match step["status"].as_str() {
                Some("completed") => "completed",
                Some("not_executed" | "awaiting_approval") => "not_executed",
                Some("failed" | "interrupted") => "failed",
                _ => "unknown",
            };
            statuses.entry((name, id)).or_default().push_back(status);
        }
    }
    let mut records = VecDeque::new();
    for call in calls {
        let Some(name) = method(call) else { continue };
        let status = call["name"]
            .as_str()
            .zip(call["call_id"].as_str())
            .and_then(|key| statuses.get_mut(&key))
            .and_then(VecDeque::pop_front)
            .unwrap_or("unknown");
        if records.len() == 24 {
            records.pop_front();
        }
        records.push_back(format!("{name}={status}"));
    }
    format!(
        "\n断点前最近的电脑操作（按顺序）：{}。已完成的动作不要重放，结果未知须先核对。旧窗口内容和截图已移除。",
        records.make_contiguous().join("、")
    )
}

pub(crate) fn resume_note(
    store: &SqliteStore,
    chat: i64,
    run: i64,
    agent: i64,
    restored: &[Value],
) -> rusqlite::Result<String> {
    let calls: Vec<_> = restored
        .iter()
        .filter(|item| {
            item["type"] == "function_call"
                && item["name"].as_str().is_some_and(|name| {
                    computer::NAMES.contains(&name) || computer::DRIVER.contains(&name)
                })
        })
        .collect();
    if calls.is_empty() {
        return Ok(String::new());
    }
    // 非桌面视图仅含步骤元数据，不读取详情和结果正文。
    let runs = store.run_records(chat, false, Some(run))?;
    let steps = runs
        .first()
        .and_then(|r| r["steps"].as_array())
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok(summary(&calls, steps, agent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn driver_observations_exclude_file_output_and_dynamic_actions() {
        for name in [
            "list_windows",
            "get_window_state",
            "verify_state",
            "get_browser_state",
        ] {
            assert!(is_read(&json!({"name":name, "arguments":{}})));
        }
        for name in [
            "click",
            "run_script",
            "run_steps",
            "browser_cdp",
            "future_plugin",
        ] {
            assert!(!is_read(&json!({"name":name, "arguments":{}})));
        }
        assert!(!is_read(
            &json!({"name":"get_window_state", "arguments":{"screenshot_out_file":"sample.png"}})
        ));
    }

    #[test]
    fn resume_uses_host_status_only_and_never_includes_window_contents_or_args() {
        let call = |method| {
            json!({
                "type":"function_call", "name":"computer_call", "call_id":"reused",
                "arguments":json!({"name":method, "arguments":{"text":"private text"}}).to_string()
            })
        };
        let step = |agent, status| {
            json!({
                "agent_id":agent, "name":"computer_call", "call_id":"reused", "status":status,
                "result":"private window data", "detail":"private path"
            })
        };
        let note = summary(
            &[
                &call("click"),
                &call("type_text"),
                &call("private\ncommand"),
                &call("get_window_state"),
            ],
            &[
                step(2, "failed"),
                step(1, "completed"),
                step(1, "not_executed"),
                step(1, "failed"),
            ],
            1,
        );
        assert!(note.contains("click=completed、type_text=not_executed、computer_call=failed、get_window_state=unknown"));
        assert!(!note.contains("private"));
        assert!(!note.contains("reused"));
    }
}
