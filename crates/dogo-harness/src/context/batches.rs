//! 仅在单轮请求仍超预算时，按完整的工具批次整理旧回执。摘要不复制参数、输出或推理。
use super::budget::opaque_bytes;
use dogo_ai::{Message, encoded_len};
use serde_json::{Value, json};
use std::collections::HashMap;

fn output(item: &Message) -> bool {
    item["type"] == "function_call_output"
}

fn complete(item: &Message) -> bool {
    (item["status"].is_null() || item["status"] == "completed")
        && item["error"].is_null()
        && item["success"] != false
        && item["dogo_ephemeral"] != true
        && item["dogo_withheld"] != true
}

/// 一次推理可能先给出公开说明，再并行调用多个工具。回执按 ID 配对，不能依赖返回顺序。
/// 出现缺失、重复或交错的调用时，整批保留。
fn paired(items: &[Message]) -> Option<Vec<&str>> {
    let mut calls = HashMap::new();
    let mut names = Vec::new();
    for item in items {
        if !complete(item) || item["role"] == "user" {
            return None;
        }
        match item["type"].as_str() {
            Some("function_call") => {
                let id = item["call_id"].as_str()?;
                if id.is_empty() || calls.insert(id, item["name"].as_str()?).is_some() {
                    return None;
                }
            }
            Some("function_call_output") => names.push(calls.remove(item["call_id"].as_str()?)?),
            Some("reasoning") => {}
            Some("message") | None if item["role"] == "assistant" => {}
            _ => return None,
        }
    }
    (calls.is_empty() && !names.is_empty()).then_some(names)
}

/// 只识别宿主已知的结果格式。未知来源、失败、状态不明、技能和重读内容均保留原批。
fn fact(name: &str, raw: &str) -> Option<String> {
    let report = if raw.trim_start().starts_with('{') {
        serde_json::from_str::<Value>(raw).ok()?
    } else {
        Value::Null
    };
    if !complete(&report) {
        return None;
    }
    let mut detail = match name {
        "run_command" if report["success"] == true && report["exit_code"] == 0 => {
            let stdout = report["stdout"].as_str()?.len();
            let stderr = report["stderr"].as_str().unwrap_or_default().len();
            format!("退出码 0，stdout {stdout}、stderr {stderr} 字节")
        }
        "write_file" | "edit_file" | "edit_range" => {
            let bytes = raw
                .strip_prefix("已写入 ")?
                .strip_suffix(" 字节")?
                .parse::<usize>()
                .ok()?;
            format!("已写入 {bytes} 字节")
        }
        "delete_file" | "move_file" if report["success"] == true => "完成".to_owned(),
        "read_file" | "computer_read_window" | "computer_list_windows" => {
            format!("返回 {} 字节", raw.len())
        }
        "search_files" => format!("返回 {} 项", report["matches"].as_array()?.len()),
        "web_search" => format!("返回 {} 项", report["results"].as_array()?.len()),
        _ => return None,
    };
    if report["truncated"] == true {
        detail.push_str("（原回执已截断）");
    }
    Some(format!("{name} {detail}"))
}

/// start 是当前问题在原始视图中的下标。历史摘要尚未插入，预览只替换回执，不改变位置。
pub(super) fn compact(
    messages: &mut Vec<Message>,
    original: &[Message],
    start: usize,
    mut excess: usize,
    recall: bool,
) -> dogo_ai::Result<usize> {
    if !recall || excess == 0 {
        return Ok(0);
    }
    let omitted = original.len() - messages.len();
    let mut offset = start;
    let mut record = original[..start]
        .iter()
        .filter(|m| m["dogo_ephemeral"] != true)
        .count();
    let mut batches = Vec::new();
    // 历史按「一次模型输出 + 连续回执」提交。编号沿用召回视图，临时通知、审核意见不占号。
    for group in original[start..].chunk_by(|a, b| !output(a) || output(b)) {
        let end = offset + group.len();
        record += group.iter().filter(|m| m["dogo_ephemeral"] != true).count();
        // Responses 将推理单列，Chat Completions 将它附在本批的第一条助手消息或调用上。
        let first = group.iter().position(|m| {
            matches!(m["type"].as_str(), Some("reasoning" | "function_call"))
                || (m["role"] == "assistant" && m["dogo_reasoning"].is_string())
        });
        if let Some(first) = first
            && let Some(names) = paired(&group[first..])
        {
            batches.push((offset + first..end, record, names));
        }
        offset = end;
    }

    // 最后一批尚需交给模型处理，即使末尾还有用户补充或未完成的调用也要保留。
    batches.pop();
    let mut removed = vec![false; messages.len()];
    let mut count = 0;
    'batch: for (range, last_record, names) in batches {
        let first_record = last_record + 1 - names.len();
        let receipts = &original[range.end - names.len()..range.end];
        let mut text = String::from("本轮已执行，勿重复。可用 recall_history 按原记录号重读回执。");
        for (i, (name, item)) in names.iter().zip(receipts).enumerate() {
            let Some(detail) = item["output"].as_str().and_then(|raw| fact(name, raw)) else {
                continue 'batch;
            };
            text.push_str(&format!("\n[{}] {detail}", first_record + i));
        }
        let range = range.start - omitted..range.end - omitted;
        let view = &mut messages[range.clone()];
        let mut reduced: Vec<_> = view
            .iter()
            .filter(|m| m["role"] == "assistant" && (m["type"] == "message" || m["type"].is_null()))
            .cloned()
            .collect();
        for message in &mut reduced {
            if let Some(fields) = message.as_object_mut() {
                // 压缩掉对应推理后只回放独立正文，不能留下指向旧输出项的协议 ID。
                fields.remove("id");
                fields.remove("dogo_reasoning");
                fields.remove("dogo_model");
            }
        }
        reduced.push(json!({"type":"message", "role":"assistant", "content":text}));
        let before = encoded_len(view)?.saturating_sub(opaque_bytes(view));
        let saved = before.saturating_sub(encoded_len(&reduced)?);
        if saved == 0 {
            continue;
        }
        // 批次位置保持到最后统一移除，避免每次压缩都搬动剩余的长历史。
        removed[range.start + reduced.len()..range.end].fill(true);
        for (slot, replacement) in view.iter_mut().zip(reduced) {
            *slot = replacement;
        }
        count += 1;
        excess = excess.saturating_sub(saved);
        if excess == 0 {
            break;
        }
    }
    let mut removed = removed.into_iter();
    messages.retain(|_| !removed.next().unwrap());
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::window;

    fn call(id: &str, name: &str) -> Message {
        json!({"type":"function_call","name":name,"call_id":id,"arguments":"PRIVATE ARGUMENT"})
    }

    fn result(id: &str, output: &str) -> Message {
        json!({"type":"function_call_output","call_id":id,"output":output})
    }

    fn read(id: &str) -> [Message; 2] {
        [call(id, "read_file"), result(id, &"读".repeat(800))]
    }

    #[test]
    fn preserve_public_messages_and_number_original_receipts_after_omission_and_preview() {
        let command = json!({"exit_code":0,"success":true,"stdout":"SECRET".repeat(2000),
                             "stderr":"警告","truncated":true});
        let mut original = vec![
            json!({"role":"user","content":"上一轮"}),
            json!({"role":"assistant","content":"旧答复"}),
            json!({"role":"user","content":"通知","dogo_ephemeral":true}),
            json!({"role":"user","content":"目标","dogo_steer":0}),
            json!({"type":"reasoning","content":"PRIVATE REASONING","encrypted_content":"OPAQUE"}),
            json!({"type":"message","role":"assistant","id":"msg_old","content":"准备核对"}),
            call("a", "run_command"),
            call("b", "read_file"),
            result("b", &"X".repeat(10000)),
            result("a", &command.to_string()),
            json!({"role":"user","content":"补充","dogo_steer":1}),
            json!({"role":"assistant","content":"临时反馈","dogo_ephemeral":true}),
            call("c", "edit_file"),
            result("c", "已写入 125 字节"),
        ];
        original[12]["arguments"] = json!({"new_text":"PRIVATE".repeat(500)}).to_string().into();
        original.extend(read("last"));
        original.push(json!({"role":"user","content":"再补充","dogo_steer":2}));
        original.push(call("pending", "read_file"));
        let (mut view, previews) = window::for_model(&original, "test", 2, true);
        assert_eq!(previews, 2);
        let before = view.clone();
        assert_eq!(
            compact(&mut view, &original, 2, usize::MAX, true).unwrap(),
            2
        );
        assert_eq!(view[..2], before[..2]);
        assert_eq!(
            view[2],
            json!({"type":"message","role":"assistant","content":"准备核对"})
        );
        assert_eq!(original[5]["id"], "msg_old");
        let summary = view[3]["content"].as_str().unwrap();
        assert!(summary.contains("[8] read_file 返回 10000 字节"));
        assert!(summary.contains("[9] run_command 退出码 0，stdout 12000、stderr 6 字节"));
        assert!(
            summary.contains("已截断")
                && summary.contains("勿重复")
                && summary.contains("recall_history")
        );
        assert!(
            !summary.contains("PRIVATE")
                && !summary.contains("SECRET")
                && !summary.contains("OPAQUE")
        );
        assert_eq!(view[4..6], before[8..10]);
        assert!(
            view[6]["content"]
                .as_str()
                .unwrap()
                .contains("[12] edit_file 已写入 125 字节")
        );
        assert!(!view[6].to_string().contains("PRIVATE"));
        assert_eq!(view[7..], before[12..]);
        assert_eq!(original[9]["output"], command.to_string());
    }

    #[test]
    fn chat_keeps_public_text_without_replaying_the_removed_batch_reasoning() {
        let mut original = vec![
            json!({"role":"user","content":"目标"}),
            json!({"type":"message","role":"assistant","content":"检查构建结果",
                "dogo_reasoning":"PRIVATE","dogo_model":"test"}),
        ];
        original.extend(read("first"));
        original.extend(read("last"));
        let mut view = original.clone();
        assert_eq!(compact(&mut view, &original, 0, 1, true).unwrap(), 1);
        assert_eq!(
            view[1],
            json!({"type":"message","role":"assistant","content":"检查构建结果"})
        );
        assert!(
            view[2]["content"]
                .as_str()
                .unwrap()
                .contains("[4] read_file")
        );
    }

    #[test]
    fn keep_entire_ambiguous_or_failed_batches_and_the_latest_complete_one() {
        let mut original = vec![json!({"role":"user","content":"目标"})];
        for status in ["failed", "unknown", "not_executed", "cancelled"] {
            original.extend([
                call("r", "read_file"),
                call("c", "run_command"),
                result("r", &"A".repeat(800)),
                result("c", &json!({"status":status,"error":"details"}).to_string()),
            ]);
        }
        original.extend([
            call("m", "mcp__demo__change"),
            result("m", &"ok".repeat(1000)),
            call("a", "read_file"),
            call("a", "read_file"),
            result("a", &"B".repeat(4096)),
            call("b", "read_file"),
            result("c", &"C".repeat(4096)),
            call("d", "read_file"),
            json!({"role":"user","content":"新要求"}),
            result("d", &"D".repeat(4096)),
            call("e", "run_command"),
            result(
                "e",
                &json!({"success":false,"exit_code":1,"stdout":"E".repeat(1024)}).to_string(),
            ),
        ]);
        original.extend(read("last"));
        original.push(call("pending", "run_command"));
        let mut view = original.clone();
        assert_eq!(
            compact(&mut view, &original, 0, usize::MAX, true).unwrap(),
            0
        );
        assert_eq!(view, original);
    }

    #[test]
    fn stop_at_budget_and_do_not_count_opaque_bytes_as_savings() {
        let mut original = vec![
            json!({"role":"user","content":"目标"}),
            json!({"type":"reasoning","encrypted_content":"Z".repeat(65536)}),
        ];
        for id in ["first", "second", "last"] {
            original.extend(read(id));
        }
        let mut view = original.clone();
        assert_eq!(
            compact(&mut view, &original, 0, usize::MAX, false).unwrap(),
            0
        );
        assert_eq!(compact(&mut view, &original, 0, 0, true).unwrap(), 0);
        assert_eq!(view, original);
        assert_eq!(compact(&mut view, &original, 0, 1, true).unwrap(), 1);
        assert_eq!(view[2..], original[4..]);
        let mut view = original.clone();
        assert_eq!(compact(&mut view, &original, 0, 3000, true).unwrap(), 2);
        assert_eq!(view[3..], original[6..]);
    }
}
