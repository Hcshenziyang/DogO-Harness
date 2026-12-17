use super::Message;
use crate::agent::Preferences;
use crate::model::ModelRef;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// 本地模型重复读取较长文件时，仅在发给模型的副本中保留最近一次相同结果。
// 工具调用和返回仍一一配对。跨用户轮次、不同范围和不同版本的结果互不替代。
fn compact_local_reads(source: &[Message], messages: &mut [Message]) {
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

/// Limit only this request. Keep prior user turns intact, including each tool batch.
pub(crate) fn window(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &[Value],
    model: &str,
    full_review: bool,
) -> Result<Vec<Message>, dogo_ai::Error> {
    let turns: Vec<_> = input
        .iter()
        .enumerate()
        .filter(|(_, item)| item["role"] == "user" && item.get("dogo_steer").is_none())
        .map(|(i, _)| i)
        .collect();
    let mut first = if prefs.history_turns == 0 {
        0
    } else {
        turns.len().saturating_sub(1 + prefs.history_turns)
    };
    let start = turns.get(first).copied().unwrap_or(0);
    let mut messages = input[start..].to_vec();
    for item in &mut messages {
        // 补充指令和原问题属于同一轮。窗口划分后剥离内部序号，任何协议都只收到标准用户消息。
        if let Some(fields) = item.as_object_mut() {
            fields.remove("dogo_steer");
        }
        // 已切换模型时不为旧推理占用窗口。保留匹配标识，让协议层在实际回退后再次核对。
        if let Some(fields) = item.as_object_mut()
            && fields.get("dogo_model").and_then(Value::as_str) != Some(model)
        {
            fields.remove("dogo_reasoning");
            fields.remove("dogo_model");
        }
    }
    if !full_review && ModelRef::parse(model).compact_reads() {
        compact_local_reads(&input[start..], &mut messages);
    }
    if prefs.context_kib == 0 {
        return Ok(messages);
    }
    let budget = (prefs.context_kib * 1024)
        .saturating_sub(serde_json::to_vec(&(instructions, tools))?.len() + 1);
    let sizes: Vec<_> = messages
        .iter()
        .map(|m| serde_json::to_vec(m).map(|s| s.len() + 1))
        .collect::<Result<_, _>>()?;
    let mut total = sizes.iter().sum::<usize>() + 2;
    while total > budget && first + 1 < turns.len() {
        total -= sizes[turns[first] - start..turns[first + 1] - start]
            .iter()
            .sum::<usize>();
        first += 1;
    }
    if let Some(&keep) = turns.get(first) {
        messages.drain(..keep - start);
    }
    if total <= budget {
        return Ok(messages);
    }
    // A successful disk read is not enough if the next prompt silently
    // omits the middle of the manuscript or the evidence for the verdict.
    let protected: HashSet<String> = messages
        .iter()
        .filter(|m| {
            full_review
                && m["type"] == "function_call"
                && matches!(m["name"].as_str(), Some("read_file" | "record_evidence"))
        })
        .filter_map(|m| m["call_id"].as_str().map(str::to_owned))
        .collect();
    let can_shorten = |m: &Message| {
        m["type"] == "function_call_output"
            && !m["call_id"]
                .as_str()
                .is_some_and(|id| protected.contains(id))
    };
    // Never split user input, function arguments or an assistant/tool pair.
    let mut remaining = messages
        .iter()
        .filter(|m| can_shorten(m) && m["output"].as_str().is_some_and(|s| s.len() > 1024))
        .count();
    for item in &mut messages {
        if total <= budget || remaining == 0 {
            break;
        }
        if !can_shorten(item) {
            continue;
        }
        let Some(body) = item["output"].as_str().filter(|s| s.len() > 1024) else {
            continue;
        };
        let cut = (total - budget).div_ceil(remaining) + 128;
        remaining -= 1;
        let keep = body.len().saturating_sub(cut).max(512) / 2;
        let head = body.floor_char_boundary(keep);
        let tail = body.ceil_char_boundary(body.len() - keep);
        let short = format!(
            "{}\n[工具结果中段省略，共 {} 字节，可按范围重读]\n{}",
            &body[..head],
            body.len(),
            &body[tail..]
        );
        total = total + serde_json::to_vec(&short)?.len() - serde_json::to_vec(body)?.len();
        item["output"] = short.into();
    }
    if total > budget {
        if !protected.is_empty() {
            return Err("上下文不足以完整审查交付文件，已停止写回。请调大助手的上下文上限".into());
        }
        return Err(
            "当前提问、工具与必要结果超过上下文预算，请调大助手的上下文上限或缩短输入".into(),
        );
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn identical_local_reads_keep_latest_and_leave_history_reviews_and_other_versions_alone() {
        let mut input = vec![json!({"role":"user","content":"read"})];
        let prefs = Preferences {
            context_kib: 0,
            history_turns: 0,
            ..Default::default()
        };
        let a = "甲".repeat(3200);
        let b = "乙".repeat(3200);
        let read = |items: &mut Vec<Message>, body: &str, args: &str| {
            let id = items.len().to_string();
            items.push(
                json!({"type":"function_call","name":"read_file","arguments":args,"call_id":id}),
            );
            items.push(json!({"type":"function_call_output","call_id":id,"output":body}));
        };
        let view = |items: &[Message], model, review| {
            window(items, &prefs, "", &[], model, review).unwrap()
        };
        for _ in 0..4 {
            read(&mut input, &a, "{}");
        }
        let visible = view(&input, "omlx/local", false);
        assert_eq!(visible.len(), input.len());
        assert_eq!(visible[8]["output"], a);
        assert!(
            serde_json::to_vec(&visible).unwrap().len() * 3
                < serde_json::to_vec(&input).unwrap().len()
        );
        for i in [2, 4, 6] {
            assert_eq!(visible[i]["call_id"], input[i - 1]["call_id"]);
            assert!(visible[i]["output"].as_str().unwrap().contains("省略"));
            assert_eq!(input[i]["output"], a);
        }
        read(&mut input, &b, "{}");
        read(&mut input, &b, r#"{"start_line":1}"#);
        input.push(json!({"role":"user","content":"read again"}));
        read(&mut input, &b, "{}");
        let visible = view(&input, "omlx/local", false);
        assert_eq!(&visible[8..], &input[8..]);
        assert_eq!(view(&input, "omlx/local", true), input);
        assert_eq!(view(&input, "remote", false), input);
    }

    #[test]
    fn steering_is_not_an_extra_turn_or_a_provider_field() {
        let input = vec![
            json!({"role":"user","content":"old"}),
            json!({"role":"assistant","content":"answer"}),
            json!({"role":"user","content":"start"}),
            json!({"type":"function_call","name":"read_file","arguments":"{}","call_id":"x"}),
            json!({"type":"function_call_output","call_id":"x","output":"file"}),
            json!({"role":"user","content":"first","dogo_steer":1}),
            json!({"role":"user","content":"second","dogo_steer":2}),
        ];
        let prefs = Preferences {
            history_turns: 1,
            ..Default::default()
        };
        let visible = window(&input, &prefs, "", &[], "remote", false).unwrap();
        assert_eq!(visible.len(), input.len());
        assert_eq!(&visible[..5], &input[..5]);
        assert_eq!(visible[6], json!({"role":"user","content":"second"}));
        assert_eq!(input[6]["dogo_steer"], 2);
    }

    #[test]
    fn context_budget_preserves_calls_and_does_not_modify_persisted_text() {
        let tools = [];
        let entries = vec![
            json!({"role":"user","content":"ancient"}),
            json!({"role":"assistant","content":"a".repeat(9000)}),
            json!({"role":"user","content":"current"}),
            json!({"type":"function_call","name":"read_file","arguments":"{}","call_id":"read"}),
            json!({"type":"function_call_output","call_id":"read","output":format!("HEAD{}TAIL","资料".repeat(7000))}),
        ];
        let prefs = Preferences {
            context_kib: 8,
            ..Default::default()
        };
        let visible = window(&entries, &prefs, "instructions", &tools, "test", false).unwrap();
        assert!(
            window(&entries, &prefs, "instructions", &tools, "test", true)
                .unwrap_err()
                .to_string()
                .contains("完整审查")
        );
        assert_eq!(visible.len(), 3);
        assert_eq!(visible[0]["content"], "current");
        assert_eq!(visible[1]["call_id"], visible[2]["call_id"]);
        let answer = visible[2]["output"].as_str().unwrap();
        assert!(answer.starts_with("HEAD") && answer.ends_with("TAIL") && answer.contains("省略"));
        assert!(
            serde_json::to_vec(&("instructions", &visible, &tools))
                .unwrap()
                .len()
                <= 8192
        );
        assert!(!entries[4]["output"].as_str().unwrap().contains("省略"));
        let large = vec![json!({"role":"user","content":"large".repeat(2000)})];
        assert!(window(&large, &prefs, "", &tools, "test", false).is_err());
    }
}
