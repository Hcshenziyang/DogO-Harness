use super::Message;
use crate::agent::Preferences;
use serde_json::Value;
use std::collections::HashSet;
use std::error::Error;

/// Limit only this request. Keep prior user turns intact, including each tool batch.
pub(crate) fn window(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &Value,
    model: &str,
    full_review: bool,
) -> Result<Vec<Message>, Box<dyn Error>> {
    let turns: Vec<_> = input
        .iter()
        .enumerate()
        .filter(|(_, item)| item["role"] == "user")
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
        if let Some(fields) = item.as_object_mut() {
            if fields.get("dogo_model").and_then(Value::as_str) != Some(model) {
                fields.remove("dogo_reasoning");
            }
            fields.remove("dogo_model");
        }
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
    fn context_budget_preserves_calls_and_does_not_modify_persisted_text() {
        let tools = json!([]);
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
