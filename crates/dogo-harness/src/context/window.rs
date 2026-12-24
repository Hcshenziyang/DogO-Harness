use crate::agent::Preferences;
use dogo_ai::Message;
use serde_json::Value;

/// Limit only this request. Keep prior user turns intact, including each tool batch.
pub fn window(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &[Value],
    model: &str,
    full_review: bool,
) -> Result<Vec<Message>, dogo_ai::Error> {
    select(input, prefs, instructions, tools, model, full_review, None)
}

/// 核心强制执行显式窗口限制。只有挂载压缩策略才允许缩短工具输出。
pub type Shorten = fn(&mut [Message], usize, usize, bool) -> dogo_ai::Result<usize>;
pub fn select(
    input: &[Message],
    prefs: &Preferences,
    instructions: &str,
    tools: &[Value],
    model: &str,
    full_review: bool,
    shorten: Option<Shorten>,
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
    if let Some(shorten) = shorten {
        total = shorten(&mut messages, total, window_bytes, full_review)?;
    }
    if total > window_bytes {
        if full_review {
            return Err("上下文不足以完整审查交付文件，已停止写回。请调大助手的上下文上限".into());
        }
        return Err(
            "当前提问、工具与必要结果超过上下文窗口，请调大助手的上下文上限或缩短输入".into(),
        );
    }
    Ok(messages)
}

#[test]
fn bare_window_never_compresses_tool_output() {
    let input = vec![
        serde_json::json!({"role":"user","content":"hello"}),
        serde_json::json!({"type":"function_call_output","output":"abc".repeat(2000)}),
    ];
    let mut prefs = Preferences {
        context_kib: 0,
        ..Default::default()
    };
    assert_eq!(
        window(&input, &prefs, "", &[], "omlx/local", false).unwrap(),
        input
    );
    prefs.context_kib = 2;
    assert!(window(&input, &prefs, "", &[], "omlx/local", false).is_err());
}
