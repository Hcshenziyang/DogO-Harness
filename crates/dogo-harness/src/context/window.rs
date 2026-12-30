//! 仅整理当前执行请求的副本，不改持久化历史、断点和工具调用标识。
use dogo_ai::Message;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// 用户补充仍属于同一个问题。即便遇到恢复的混合批次，也不能从一对调用和回执中间切开。
pub(super) fn turns(input: &[Message]) -> Vec<usize> {
    let mut starts = vec![];
    let mut pending = HashSet::new();
    for (index, item) in input.iter().enumerate() {
        if item["role"] == "user" && item.get("dogo_steer").is_none() && pending.is_empty() {
            starts.push(index);
        }
        if let Some(id) = item["call_id"].as_str() {
            if item["type"] == "function_call" {
                pending.insert(id);
            } else if item["type"] == "function_call_output" {
                pending.remove(id);
            }
        }
    }
    starts
}

/// 生成本次请求时直接放进预览，跳过会被替换的完整工具回执。
fn projected(
    input: &[Message],
    previews: impl Iterator<Item = (usize, String)>,
) -> (Vec<Message>, usize) {
    let mut previews = previews.peekable();
    let mut out = Vec::with_capacity(input.len());
    let mut count = 0;
    for (i, item) in input.iter().enumerate() {
        if let Some((_, preview)) = previews.next_if(|(index, _)| *index == i)
            && let Some(fields) = item.as_object()
        {
            let mut record = serde_json::Map::with_capacity(fields.len());
            for (key, value) in fields {
                if key != "output" {
                    record.insert(key.clone(), value.clone());
                }
            }
            record.insert("output".into(), preview.into());
            out.push(Value::Object(record));
            count += 1;
        } else {
            out.push(item.clone());
        }
    }
    (out, count)
}

pub(super) fn for_model(
    input: &[Message],
    model: &str,
    omitted: usize,
    recall: bool,
) -> (Vec<Message>, usize) {
    let (mut messages, count) = projected(&input[omitted..], automatic(input, omitted, recall));
    for item in &mut messages {
        if let Some(fields) = item.as_object_mut() {
            fields.remove("dogo_steer");
            fields.remove("dogo_ephemeral");
            fields.remove("dogo_withheld");
            // 只向原模型回放推理。协议层在实际回退后仍需再次核对。
            if fields.get("dogo_model").and_then(Value::as_str) != Some(model) {
                fields.remove("dogo_reasoning");
                fields.remove("dogo_model");
            }
        }
    }
    (messages, count)
}

const AUTO_THRESHOLD: usize = 8 * 1024;
const PREVIEW: usize = 4 * 1024;
const BRIEF: usize = 768;

struct Receipt<'a> {
    index: usize,
    record: usize,
    name: &'a str,
    raw: &'a str,
}

/// 只处理有配对调用的回执。临时反馈和通知不占用原文记录编号。
fn receipts(input: &[Message], start: usize) -> impl Iterator<Item = Receipt<'_>> {
    let mut calls = HashMap::new();
    let mut record = start;
    input[start..]
        .iter()
        .enumerate()
        .filter_map(move |(index, item)| {
            if item["dogo_ephemeral"] != true {
                record += 1;
            }
            let id = item["call_id"].as_str()?;
            if item["type"] == "function_call" {
                calls.insert(id, item["name"].as_str().unwrap_or_default());
            } else if item["type"] == "function_call_output" {
                let name = calls.remove(id)?;
                if protected(item) {
                    return None;
                }
                return Some(Receipt {
                    index,
                    record,
                    name,
                    raw: item["output"].as_str()?,
                });
            }
            None
        })
}

fn protected(report: &Value) -> bool {
    !report["error"].is_null()
        || report["success"] == false
        || matches!(
            report["status"].as_str(),
            Some("unknown" | "not_executed" | "failed" | "error" | "cancelled" | "canceled")
        )
}

impl Receipt<'_> {
    fn excerpt(&self, body: &str, budget: usize, recall: bool) -> Option<String> {
        if body.len() <= budget {
            return None;
        }
        let reference = if recall {
            format!("，可用 recall_history 重读记录 {}", self.record)
        } else {
            String::new()
        };
        let marker = format!("\n[已省略中段，共 {} 字节{reference}]\n", body.len());
        let edge = budget.saturating_sub(marker.len()) / 2;
        Some(format!(
            "{}{marker}{}",
            &body[..body.floor_char_boundary(edge)],
            &body[body.ceil_char_boundary(body.len() - edge)..]
        ))
    }

    /// 只收短可回看的数据。技能指令、控制结果、回看内容、写入与未知来源均保留。
    fn preview(&self, budget: usize, recall: bool) -> Option<String> {
        if self.raw.len() <= budget {
            return None;
        }
        match self.name {
            "read_file" | "search_files" | "computer_read_window" | "computer_list_windows" => {
                if self.raw.trim_start().starts_with('{')
                    && let Ok(report) = serde_json::from_str::<Value>(self.raw)
                    && protected(&report)
                {
                    return None;
                }
                self.excerpt(self.raw, budget, recall)
            }
            "run_command" | "service_output" => {
                let mut report: Value = serde_json::from_str(self.raw).ok()?;
                if protected(&report)
                    || report["exit_code"].as_i64().is_some_and(|code| code != 0)
                    || (self.name == "run_command" && report["success"] != true)
                    || (self.name == "service_output"
                        && report["status"] != "running"
                        && !(report["status"] == "exited" && report["exit_code"] == 0))
                {
                    return None;
                }
                // 只改正文，保留退出码、服务状态与其他元数据。两个日志流共用预览空间。
                let fields: &[&str] = if self.name == "run_command" {
                    &["stdout", "stderr"]
                } else {
                    &["output"]
                };
                let room = budget.saturating_sub(192);
                let mut changed = false;
                for &field in fields {
                    let other = fields
                        .iter()
                        .filter(|&&key| key != field)
                        .filter_map(|&key| report[key].as_str())
                        .map(str::len)
                        .sum::<usize>();
                    let share = room - other.min(room / 2);
                    if let Some(body) = report[field].as_str()
                        && let Some(short) = self.excerpt(body, share, recall)
                    {
                        report[field] = short.into();
                        changed = true;
                    }
                }
                if !changed {
                    return None;
                }
                report["truncated"] = true.into();
                let short = report.to_string();
                (short.len() < self.raw.len()).then_some(short)
            }
            _ => None,
        }
    }
}

/// 超长结果在进入执行请求时直接生成预览，不唤醒调度者、不操作原始历史。
pub(super) fn automatic(
    input: &[Message],
    start: usize,
    recall: bool,
) -> impl Iterator<Item = (usize, String)> {
    receipts(input, start)
        .filter(|r| r.raw.len() > AUTO_THRESHOLD)
        .filter_map(move |r| Some((r.index, r.preview(PREVIEW, recall)?)))
}

/// 独立执行上下文没有回看工具。仅整理已读过的旧回执，最后一批并行调用保留完整结果。
pub(crate) fn compact_auxiliary(input: &[Message]) -> Vec<Message> {
    let last = input
        .iter()
        .rposition(|m| m["type"] == "function_call")
        .unwrap_or(0);
    projected(input, automatic(&input[..last], 0, false)).0
}

/// 从原文重新截取。已预览的结果不重复计数，但二次缩短仍须扣除实际减少的 JSON 字节。
pub(super) fn shorten(
    input: &[Message],
    messages: &mut [Message],
    start: usize,
    mut excess: usize,
    recall: bool,
) -> dogo_ai::Result<(usize, usize)> {
    let mut additional = 0;
    let mut reduction = 0;
    for receipt in receipts(input, start) {
        if excess == 0 {
            break;
        }
        let Some(short) = receipt.preview(BRIEF, recall) else {
            continue;
        };
        let output = &mut messages[receipt.index]["output"];
        let saved = dogo_ai::encoded_len(&*output)?.saturating_sub(dogo_ai::encoded_len(&short)?);
        if saved > 0 {
            additional += usize::from(output.as_str() == Some(receipt.raw));
            *output = short.into();
            reduction += saved;
            excess = excess.saturating_sub(saved);
        }
    }
    Ok((additional, reduction))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn append(items: &mut Vec<Message>, name: &str, raw: &str) {
        let id = items.len().to_string();
        items.push(json!({"type":"function_call","name":name,"call_id":id}));
        items.push(json!({"type":"function_call_output","call_id":id,"output":raw}));
    }

    #[test]
    fn auxiliary_preview_keeps_the_most_recent_parallel_batch_and_has_no_recall_route() {
        let text = "资料".repeat(2000);
        let mut history = vec![];
        append(&mut history, "search_files", &text);
        history.extend([
            json!({"type":"function_call","name":"read_file","call_id":"a"}),
            json!({"type":"function_call","name":"read_file","call_id":"b"}),
            json!({"type":"function_call_output","call_id":"b","output":text}),
            json!({"type":"function_call_output","call_id":"a","output":text}),
        ]);
        let original = history;
        let history = compact_auxiliary(&original);
        assert_eq!(history[0], original[0]);
        let old = history[1]["output"].as_str().unwrap();
        assert!(old.contains("已省略中段") && !old.contains("recall_history"));
        assert_eq!(history[2..], original[2..]);
    }

    #[test]
    fn structured_logs_preserve_status_and_exit_code() {
        let log = "log".repeat(5000);
        let mut history = vec![];
        append(
            &mut history,
            "run_command",
            &json!({"success":true,"exit_code":0,"stdout":log,"stderr":log}).to_string(),
        );
        append(
            &mut history,
            "service_output",
            &json!({"status":"running","id":"active","output":log}).to_string(),
        );
        let previews = automatic(&history, 0, true).collect::<Vec<_>>();
        assert_eq!(previews.len(), 2);
        let command: Value = serde_json::from_str(&previews[0].1).unwrap();
        let service: Value = serde_json::from_str(&previews[1].1).unwrap();
        assert_eq!(command["exit_code"], 0);
        assert_eq!(command["success"], true);
        assert_eq!(command["truncated"], true);
        assert_eq!(service["id"], "active");
        assert_eq!(service["status"], "running");
        for field in ["stdout", "stderr"] {
            assert!(command[field].as_str().unwrap().contains("记录 2"));
        }
        assert!(service["output"].as_str().unwrap().contains("记录 4"));
        assert!(previews.iter().all(|(_, s)| s.len() <= PREVIEW));
    }

    #[test]
    fn automatic_and_strong_modes_never_hide_control_results_or_failed_actions() {
        let text = "重要结果".repeat(2000);
        let mut history = vec![];
        for name in [
            "write_file",
            "edit_file",
            "recall_history",
            "supervisor_report",
            "computer_call",
            "other",
        ] {
            append(&mut history, name, &text);
        }
        for status in ["unknown", "failed", "not_executed"] {
            append(
                &mut history,
                "search_files",
                &json!({"status":status,"error":text}).to_string(),
            );
        }
        append(
            &mut history,
            "run_command",
            &json!({"success":false,"exit_code":1,"stderr":text}).to_string(),
        );
        history.push(json!({"type":"function_call_output","call_id":"unmatched","output":text}));
        assert_eq!(automatic(&history, 0, true).count(), 0);
        let mut messages = history.clone();
        assert_eq!(
            shorten(&history, &mut messages, 0, usize::MAX, true).unwrap(),
            (0, 0)
        );
        assert_eq!(history, messages);
    }
}
