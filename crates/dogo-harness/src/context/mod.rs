//! 为每次模型请求组装和裁剪上下文，不修改持久化的原始历史。
mod assemble;
mod budget;
mod compact;
mod recall;
mod summary;
pub(crate) use assemble::Plan;
pub(crate) use budget::ContextRequest;
mod window;

pub(crate) use recall::visible_record;
pub use window::window;

use crate::runtime::turn::TurnContext;
use serde_json::Value;
use std::{borrow::Cow, collections::HashSet};

/// 只筛选本轮开始前的记忆调用及对应结果。新调用即使被拒绝，也必须向模型返回配对结果。
/// 记忆插件移出构建后仍需识别已保存的记录。原历史与断点的顺序和位置保持不变。
pub(crate) fn model_history<'a>(
    context: &TurnContext<'_>,
    messages: &'a [Value],
) -> Cow<'a, [Value]> {
    let prior = context.prior_messages.min(messages.len());
    if (context.tools.capabilities.memory && cfg!(feature = "memory")) || prior == 0 {
        return Cow::Borrowed(messages);
    }
    without_memory(messages, prior)
}

fn without_memory(messages: &[Value], prior: usize) -> Cow<'_, [Value]> {
    let memory_call = |item: &Value| {
        item["type"] == "function_call"
            && matches!(
                item["name"].as_str(),
                Some("read_memory" | "write_memory" | "memory_update")
            )
    };
    if !messages[..prior].iter().any(memory_call) {
        return Cow::Borrowed(messages);
    }
    let mut hidden = HashSet::new();
    let mut visible = Vec::with_capacity(messages.len());
    for item in &messages[..prior] {
        if item["role"] == "user" && item.get("dogo_steer").is_none() {
            hidden.clear();
        }
        if memory_call(item) {
            hidden.insert(item["call_id"].as_str());
            continue;
        }
        if item["type"] == "function_call_output" && hidden.remove(&item["call_id"].as_str()) {
            continue;
        }
        visible.push(item.clone());
    }
    visible.extend_from_slice(&messages[prior..]);
    Cow::Owned(visible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filter_only_prior_memory_pairs_in_mixed_tool_batches() {
        let input = vec![
            json!({"role":"user","content":"普通正文"}),
            json!({"type":"function_call","name":"read_memory","call_id":"a"}),
            json!({"type":"function_call","name":"load_skill","call_id":"b"}),
            json!({"type":"function_call_output","call_id":"b","output":"skill"}),
            json!({"type":"function_call_output","call_id":"a","output":"private"}),
            json!({"role":"user","content":"本轮"}),
            json!({"type":"function_call","name":"write_memory","call_id":"a"}),
            json!({"type":"function_call_output","call_id":"a","output":"not_executed"}),
        ];
        let visible = without_memory(&input, 5);
        let expected: Vec<_> = [0, 2, 3, 5, 6, 7].map(|i| input[i].clone()).into();
        assert_eq!(&*visible, expected.as_slice());
        assert_eq!(input[4]["output"], "private");
    }
}
