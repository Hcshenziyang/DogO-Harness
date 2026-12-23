use crate::agent::Preferences;
use dogo_ai::Message;
use serde_json::Value;
use std::collections::HashSet;

/// Limit only this request. Keep prior user turns intact, including each tool batch.
pub fn window(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &[Value],
    model: &str,
    full_review: bool,
) -> Result<Vec<Message>, dogo_ai::Error> {
    let mut prompt = crate::runtime::turn::StepPrompt {
        instructions: instructions.to_owned(),
        definitions: tools.to_vec(),
        recall: false,
        commentary: false,
    };
    Ok(super::Plan::default()
        .build(model, prefs, input, &mut prompt, full_review, false)?
        .messages)
}

pub(super) fn select(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &[Value],
    model: &str,
    full_review: bool,
) -> dogo_ai::Result<Vec<Message>> {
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
    if prefs.context_kib == 0 {
        return Ok(messages);
    }
    let window_bytes = (prefs.context_kib * 1024)
        .saturating_sub(serde_json::to_vec(&(instructions, tools))?.len() + 1);
    let sizes: Vec<_> = messages
        .iter()
        .map(|m| serde_json::to_vec(m).map(|s| s.len() + 1))
        .collect::<Result<_, _>>()?;
    let mut total = sizes.iter().sum::<usize>() + 2;
    while total > window_bytes && first + 1 < turns.len() {
        total -= sizes[turns[first] - start..turns[first + 1] - start]
            .iter()
            .sum::<usize>();
        first += 1;
    }
    if let Some(&keep) = turns.get(first) {
        messages.drain(..keep - start);
    }
    if total <= window_bytes {
        return Ok(messages);
    }
    // 审查必须看到完整的读取结果，窗口放不下时明确失败。
    let protected: HashSet<String> = messages
        .iter()
        .filter(|m| full_review && m["type"] == "function_call" && m["name"] == "read_file")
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
        if total <= window_bytes || remaining == 0 {
            break;
        }
        if !can_shorten(item) {
            continue;
        }
        let Some(body) = item["output"].as_str().filter(|s| s.len() > 1024) else {
            continue;
        };
        let cut = (total - window_bytes).div_ceil(remaining) + 128;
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
    if total > window_bytes {
        if !protected.is_empty() {
            return Err("上下文不足以完整审查交付文件，已停止写回。请调大助手的上下文上限".into());
        }
        return Err(
            "当前提问、工具与必要结果超过上下文窗口，请调大助手的上下文上限或缩短输入".into(),
        );
    }
    Ok(messages)
}

/// 工具对可能已被移除，按用户消息顺序映射回原始记录编号。补充消息不是新轮次。
pub(super) fn trim_turns(
    original: &[Message],
    messages: &mut Vec<Message>,
    start: usize,
    target: usize,
    max: usize,
) -> dogo_ai::Result<usize> {
    let mut bytes = serde_json::to_vec(messages)?.len();
    if bytes <= target {
        return Ok(start);
    }
    let users = original
        .iter()
        .enumerate()
        .skip(start)
        .filter(|(_, m)| m["role"] == "user");
    let retained = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m["role"] == "user");
    let mut omitted = start;
    let mut cut = 0;
    for ((index, m), (pos, _)) in users.zip(retained).skip(1) {
        if bytes <= target {
            break;
        }
        if m.get("dogo_steer").is_some() {
            continue;
        }
        bytes = bytes.saturating_sub(
            serde_json::to_vec(&messages[cut..pos])?
                .len()
                .saturating_sub(1),
        );
        cut = pos;
        omitted = index;
    }
    if bytes > max {
        return Err(
            "当前指令和必要操作超出本地模型的可用窗口，请缩短输入或检查模型窗口设置。".into(),
        );
    }
    messages.drain(..cut);
    Ok(omitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_archive_preserves_recent_results_and_stable_prefix() {
        let prefs = Preferences {
            context_kib: 0,
            history_turns: 0,
            ..Default::default()
        };
        let mut input = vec![json!({"role":"user","content":"检查"})];
        for i in 0..110 {
            input.push(json!({"type":"function_call","call_id":i.to_string(),"name":if i==1 {"write_file"} else {"read_file"},"arguments":"{}"}));
            input.push(json!({"type":"function_call_output","call_id":i.to_string(),"output":"图".repeat(1300)}));
        }
        let view =
            |data: &[Message], model, review| window(data, &prefs, "", &[], model, review).unwrap();
        let out = view(&input, "omlx/qwen", false);
        assert!(out[2]["output"].as_str().unwrap().contains("已压缩"));
        assert_eq!(out[4], input[4]);
        assert_eq!(out.last(), input.last());
        assert_eq!(out.len(), input.len());
        assert_eq!(view(&input, "remote", false), input);
        assert_eq!(view(&input, "omlx/qwen", true), input);
        input.push(json!({"role":"user","content":"继续"}));
        assert_eq!(&view(&input, "omlx/qwen", false)[..out.len()], out);
    }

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
    fn context_window_bytes_preserves_calls_and_does_not_modify_persisted_text() {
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
