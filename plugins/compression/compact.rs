//! 所有本地推理仅整理模型副本，不改会话、断点和原始记录编号。
use dogo_ai::Message;
use std::collections::{HashMap, HashSet};

// 本地模型重复读取较长文件时，仅在发给模型的副本中保留最近一次相同结果。
// 工具调用和返回仍一一配对。跨用户轮次、不同范围和不同版本的结果互不替代。
pub(super) fn compact_local_reads(source: &[Message], messages: &mut [Message]) {
    let mut reads = HashMap::new();
    let mut previous = HashMap::<&str, (usize, &str)>::new();
    for (i, item) in source.iter().enumerate() {
        if item["role"] == "user" {
            reads.clear();
            previous.clear();
        }
        let Some(id) = item["call_id"].as_str() else {
            continue;
        };
        if item["type"] == "function_call" {
            reads.remove(id);
            if item["name"] == "read_file"
                && let Some(args) = item["arguments"].as_str()
            {
                reads.insert(id, args);
            }
        } else if item["type"] == "function_call_output"
            && let Some(args) = reads.remove(id)
            && let Some(body) = item["output"].as_str()
            && let Some((index, old)) = previous.insert(args, (i, body))
            && body.len() >= 1024
            && body == old
            && !body.starts_with("{\"error\"")
        {
            messages[index]["output"] = "本轮后续相同读取已返回相同内容，省略此重复副本。".into();
        }
    }
}

// 按原始读取量分段，避免每新增一条消息就改写整个前缀。只缩短可重读的旧结果，
// 保留最近至少 128 KiB、用户指令、操作回执和工具配对。阈值是字节数，不是 token 数。
pub(super) fn compact_local_archive(source: &[Message], messages: &mut [Message]) -> bool {
    const SEGMENT: usize = 128 * 1024;
    let mut reads = HashSet::new();
    let mut archive = Vec::new();
    let mut bytes = 0;
    for (index, item) in source.iter().enumerate() {
        let Some(id) = item["call_id"].as_str() else {
            continue;
        };
        if item["type"] == "function_call" {
            if matches!(item["name"].as_str(), Some("read_file" | "search_files")) {
                reads.insert(id);
            }
        } else if item["type"] == "function_call_output"
            && reads.remove(id)
            && let Some(body) = item["output"].as_str()
            && !body.starts_with("{\"error\"")
        {
            bytes += body.len();
            archive.push((index, bytes));
        }
    }
    if bytes < 3 * SEGMENT {
        return false;
    }
    let cutoff = (bytes / SEGMENT - 1) * SEGMENT;
    for (index, end) in archive {
        if end > cutoff {
            break;
        }
        let output = &mut messages[index]["output"];
        if let Some(body) = output.as_str().filter(|s| s.len() > 768) {
            *output = format!(
                "{}\n[旧读取结果已压缩，原长 {} 字节，需要时请按范围重读]\n{}",
                &body[..body.floor_char_boundary(256)],
                body.len(),
                &body[body.ceil_char_boundary(body.len() - 128)..]
            )
            .into();
        }
    }
    true
}

pub(crate) fn compact(
    messages: &mut Vec<Message>,
    tail: usize,
    budget: usize,
) -> dogo_ai::Result<usize> {
    let end = messages.len().saturating_sub(tail);
    // 仅成对移除已完成、可重新获取的读取。
    let mut size = serde_json::to_vec(&messages[..end])?.len();
    if size <= budget {
        return Ok(0);
    }
    // 仅缩短较早的成功命令输出。失败原因、退出码、写操作及最近三个结果仍然完整。
    let recent = messages[..end]
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m["type"] == "function_call_output")
        .nth(2)
        .map_or(0, |(i, _)| i);
    let mut commands = HashSet::new();
    for item in &mut messages[..recent] {
        let Some(id) = item["call_id"].as_str() else {
            continue;
        };
        if item["type"] == "function_call" && item["name"] == "run_command" {
            commands.insert(id.to_owned());
        } else if item["type"] == "function_call_output"
            && commands.remove(id)
            && let Some(raw) = item["output"].as_str().filter(|s| s.len() > 2048)
            && let Ok(mut report) = serde_json::from_str::<Message>(raw)
            && report["success"] == true
        {
            for field in ["stdout", "stderr"] {
                if let Some(text) = report[field].as_str().filter(|t| t.len() > 1024) {
                    report[field] = format!(
                        "{}\n[历史输出已压缩]\n{}",
                        &text[..text.floor_char_boundary(256)],
                        &text[text.ceil_char_boundary(text.len() - 512)..]
                    )
                    .into();
                    report["truncated"] = true.into();
                }
            }
            let short = report.to_string();
            if short.len() < raw.len() {
                size = size.saturating_sub(raw.len() - short.len());
                item["output"] = short.into();
            }
        }
    }
    let prefix = &messages[..end];
    let mut calls = HashMap::new();
    let mut pairs = Vec::new();
    for (i, m) in prefix.iter().enumerate() {
        let Some(id) = m["call_id"].as_str() else {
            continue;
        };
        if m["type"] == "function_call" {
            calls.insert(id, i);
        } else if m["type"] == "function_call_output"
            && let Some(j) = calls.remove(id)
        {
            let call = &prefix[j];
            if matches!(call["name"].as_str(), Some("read_file" | "search_files"))
                && let Some(body) = m["output"].as_str()
                && !body.trim_start().starts_with("{\"error\"")
            {
                let bytes = serde_json::to_vec(call)?.len() + serde_json::to_vec(m)?.len();
                pairs.push((j, i, bytes));
                size = size.saturating_sub(bytes);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut drop = HashSet::new();
    let mut kept = 0;
    for (j, i, bytes) in pairs.into_iter().rev() {
        let call = &prefix[j];
        let key = (&call["name"], &call["arguments"], &prefix[i]["output"]);
        if !seen.insert(key) || (kept >= 3 && size + bytes > budget) {
            drop.extend([j, i]);
        } else {
            kept += 1;
            size += bytes;
        }
    }
    let removed = drop.len() / 2;
    // Responses 推理项属于同批输出。仅在这批工具全部被裁掉时连带移除，
    // 混合批次、未完成的调用、最新尾部及持久化断点均保持原样。
    let mut reasoning = Vec::new();
    let mut calls = Vec::new();
    for (index, item) in prefix.iter().enumerate() {
        match item["type"].as_str() {
            Some("reasoning") => reasoning.push(index),
            Some("function_call") => calls.push(index),
            Some("function_call_output") => {
                if !calls.is_empty() && calls.iter().all(|id| drop.contains(id)) {
                    drop.extend(reasoning.iter().copied());
                }
                calls.clear();
                reasoning.clear();
            }
            _ if item["role"] == "user" => {
                reasoning.clear();
                calls.clear();
            }
            _ => {}
        }
    }
    let mut i = 0;
    messages.retain(|_| {
        i += 1;
        !drop.contains(&(i - 1))
    });
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn keeps_mutations_steering_and_live_tail() {
        let mut items = vec![json!({"role":"user","content":"目标"})];
        for i in 0..50 {
            items.push(json!({"type":"function_call","name":if i==0 {"edit_file"} else {"read_file"},"arguments":"{}","call_id":i.to_string()}));
            items.push(json!({"type":"function_call_output","output":"图".repeat(1600),"call_id":i.to_string()}));
        }
        items.push(json!({"role":"user","dogo_steer":2,"content":"继续"}));
        let original = items.clone();
        assert_eq!(compact(&mut items, 3, 144 * 1024).unwrap(), 47);
        assert_eq!(&items[..3], &original[..3]);
        assert_eq!(&items[3..], &original[97..]);
    }
}

#[test]
fn removes_only_orphaned_response_reasoning() {
    use serde_json::json;
    let mut items = Vec::new();
    for i in 0..8 {
        items.push(json!({"type":"reasoning","id":i,"encrypted_content":"x".repeat(2048)}));
        items.push(json!({"type":"function_call","name":"read_file","arguments":i.to_string(),"call_id":i.to_string()}));
        if i == 1 {
            items.push(json!({"type":"function_call","name":"edit_file","call_id":"w"}));
        }
        items.push(json!({"type":"function_call_output","call_id":i.to_string(),"output":"text"}));
        if i == 1 {
            items.push(json!({"type":"function_call_output","call_id":"w","output":"ok"}));
        }
    }
    assert_eq!(compact(&mut items, 3, 100).unwrap(), 4);
    assert_eq!(
        items
            .iter()
            .filter_map(|m| m["id"].as_i64())
            .collect::<Vec<_>>(),
        [1, 4, 5, 6, 7]
    );
}
