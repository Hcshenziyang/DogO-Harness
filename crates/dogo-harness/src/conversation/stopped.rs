//! 停止只结束执行。后续请求照常读取本轮，原始气泡和断点都不改写。
use super::{Message, assistant_text, public_user};
use serde_json::json;

/// 用户原话、补充指令和最后的流式正文以时间线为准。断点补齐工具批次及其先后顺序，
/// 可能还没有最新的引导，也可能包含与流式正文相同的工具前言。
pub(super) fn append(history: &mut Vec<Message>, snapshot: Vec<Message>, exchange: Vec<Message>) {
    let partial = snapshot.last().and_then(assistant_text).unwrap_or_default();
    let pending = snapshot.iter().filter(|m| m["pending"] == true).count();
    let mut users = snapshot.iter().filter(|m| m["role"] == "user").peekable();
    if let Some(original) = users.next() {
        history.push(public_user(original));
    }
    let mut last_body = None;
    for item in exchange {
        if item["type"] == "function_call" || item["type"] == "function_call_output" {
            history.push(item);
        } else if let Some(ordinal) = item["dogo_steer"].as_u64() {
            while let Some(user) =
                users.next_if(|m| m["dogo_steer"].as_u64().is_some_and(|n| n <= ordinal))
            {
                history.push(public_user(user));
            }
        } else if let Some(text) = assistant_text(&item) {
            last_body = Some(text);
            history.push(item);
        }
    }
    history.extend(users.map(public_user));
    // 在等待工具时停止，最后一段流式文字已经随调用写进断点，保留它原来的位置。
    let mut text = if !partial.is_empty() && last_body.as_ref() != Some(&partial) {
        format!("{partial}\n\n")
    } else {
        String::new()
    };
    if pending > 0 {
        text.push_str(&format!(
            "[用户中断了本轮执行，最后 {pending} 条补充指令当时尚未生效。]"
        ));
    } else {
        text.push_str("[用户中断了本轮执行。]");
    }
    history.push(json!({"type":"message","role":"assistant","content":text}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_steering_between_tool_batches_only_once() {
        let question = json!({"type":"message","role":"user","content":"查资料"});
        let change = json!({"type":"message","role":"user","content":"只看本地","dogo_steer":1});
        let partial = json!({"type":"message","role":"assistant","content":"继续核对"});
        let snapshot = vec![question.clone(), change.clone(), partial.clone()];
        let exchange = vec![
            question,
            json!({"type":"function_call","call_id":"a"}),
            json!({"type":"function_call_output","call_id":"a","output":"结果"}),
            change,
            partial,
            json!({"type":"function_call","call_id":"b"}),
            json!({"type":"function_call_output","call_id":"b","output":"中断"}),
        ];
        let mut history = Vec::new();
        append(&mut history, snapshot, exchange);
        assert_eq!(history.len(), 8);
        assert_eq!(history[2]["call_id"], "a");
        assert_eq!(history[3]["content"], "只看本地");
        assert_eq!(history[4]["content"], "继续核对");
        assert_eq!(history[5]["call_id"], "b");
        assert_eq!(history[7]["content"], "[用户中断了本轮执行。]");
    }
}
