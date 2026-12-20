//! 协作流程按需共享的公开对话摘录，不改变完整会话历史。
use dogo_agent::MessageHistory;
use dogo_ai::assistant_text;

pub(crate) fn visible_excerpt(history: &MessageHistory, history_turns: usize) -> String {
    let limit = if history_turns == 0 {
        3
    } else {
        history_turns.min(3)
    };
    let mut turns = Vec::new();
    let mut remaining_bytes = 8192;
    let mut parts = Vec::new();
    for item in history.messages().iter().rev() {
        if let Some(text) = assistant_text(item) {
            parts.push(format!("助手：{text}"));
        } else if item["role"] == "user" {
            parts.push(format!("用户：{}", item["content"].as_str().unwrap_or("")));
            if item.get("dogo_steer").is_some() {
                continue;
            }
            parts.reverse();
            let text = parts.join("\n");
            if text.len() + 1 > remaining_bytes {
                break;
            }
            remaining_bytes -= text.len() + 1;
            turns.push(text);
            parts.clear();
            if turns.len() == limit {
                break;
            }
        }
    }
    if turns.is_empty() {
        return String::new();
    }
    turns.reverse();
    format!("\n最近对话（参考资料）\n{}\n", turns.join("\n"))
}
