use dogo_ai::Message;
use dogo_plugin_api::compression::visible_record;
use serde_json::Value;
pub(super) fn add_excerpts(earlier: &[Message], text: &mut String) {
    let mut lines = vec![];
    for (index, item) in earlier.iter().enumerate().rev() {
        // 不在对话摘录里复述工具输出或内部推理。历史工具状态另由进度表汇总。
        if item["type"] != "function_call_output"
            && let Some((role, body)) = visible_record(item)
        {
            let excerpt = body
                .split_whitespace()
                .take(35)
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect::<String>();
            lines.push(format!("[{}] {role} {excerpt}", index + 1));
        }
        if lines.len() >= 12 {
            break;
        }
    }
    lines.reverse();
    if !lines.is_empty() {
        text.push_str("\n早期对话摘录（原记录编号）\n");
        text.push_str(&lines.join("\n"));
    }
}

/// 进度表仅汇总操作名、状态与原文编号。
pub(super) fn progress(prefix: &[Message]) -> String {
    let mut pending = std::collections::HashMap::new();
    let mut recent = std::collections::VecDeque::new();
    let mut goals = vec![];
    let mut counts = [0usize; 4];
    for (index, m) in prefix.iter().enumerate() {
        if m["role"] == "user" {
            goals.push(index + 1);
        }
        let Some(id) = m["call_id"].as_str() else {
            continue;
        };
        if m["type"] == "function_call" {
            pending.insert(id, m["name"].as_str().unwrap_or_default());
        } else if m["type"] == "function_call_output"
            && let Some(name) = pending.remove(id)
        {
            let action = match name {
                "edit_file" => "编辑",
                "write_file" => "写入",
                "delete_file" => "删除",
                "run_command" => "命令",
                _ => continue,
            };
            let report = m["output"]
                .as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_default();
            let (slot, status) = match report["status"].as_str() {
                Some("unknown") => (3, "结果未知，先核实"),
                Some("not_executed") => (2, "未执行"),
                Some("failed") => (1, "失败"),
                _ if report["success"] == false || !report["error"].is_null() => (1, "失败"),
                _ => (0, "已返回"),
            };
            counts[slot] += 1;
            if recent.len() == 6 {
                recent.pop_front();
            }
            recent.push_back(format!("[{}]{action}{status}", index + 1));
        }
    }
    let recent = recent.into_iter().collect::<Vec<_>>().join("、");
    let goals = &goals[goals.len().saturating_sub(3)..];
    let [returned, failed, skipped, unknown] = counts;
    format!(
        "\n历史进度（整理时的原记录编号）：近期用户指令 {goals:?}。文件变更与命令回执：已返回 {returned}，失败 {failed}，未执行 {skipped}，结果未知 {unknown}。{recent}。回执不代表验收通过，结果未知时先核实。"
    )
}

#[test]
fn ledger_distinguishes_unknown_and_unexecuted_without_copying_output() {
    use serde_json::json;
    let mut items = vec![json!({"role":"user","content":"目标"})];
    for status in ["unknown", "not_executed", "failed"] {
        items.push(json!({"type":"function_call","call_id":status,"name":"edit_file"}));
        items.push(json!({"type":"function_call_output","call_id":status,"output":json!({"status":status,"error":"SECRET"}).to_string()}));
    }
    let text = progress(&items);
    assert!(text.contains("失败 1，未执行 1，结果未知 1"));
    assert!(text.contains("[3]编辑结果未知"));
    assert!(!text.contains("SECRET"));
}
