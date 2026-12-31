//! 为每次模型请求组装和裁剪上下文，不修改持久化的原始历史。
mod assemble;
mod batches;
mod budget;
mod recall;
mod window;

pub use assemble::{Compression, CompressionInput, Factory};
pub(crate) use recall::restrict_recalls;
pub use recall::visible_record;

pub(crate) use assemble::{Assembled, Plan};
pub(crate) use budget::{Directive, Metrics, Mode, input_limit, is_context_error};
pub(crate) use window::compact_auxiliary;

use crate::runtime::turn::TurnContext;
use serde_json::Value;
use std::{borrow::Cow, collections::HashSet};

/// 只筛选本轮开始前的窗口、记忆调用及对应结果。新调用即使被拒绝，也必须向模型返回配对结果。
/// 记忆插件移出构建后仍需识别已保存的记录。原历史与断点的顺序和位置保持不变。
pub(crate) fn model_history<'a>(
    context: &TurnContext<'_>,
    messages: &'a [Value],
) -> Cow<'a, [Value]> {
    if let Some(start) = context.handoff_start {
        return Cow::Owned(restart(
            messages,
            context.offset,
            start,
            context.prior_messages,
        ));
    }
    // 调度模式下，上轮公开问答也只属于调度 Agent。执行 Agent 只能回读自己的分工。
    if context.coordinated {
        return without_private_tools(
            &messages[context.offset..],
            context
                .prior_messages
                .saturating_sub(context.offset)
                .min(messages.len() - context.offset),
        );
    }
    let prior = context.prior_messages.min(messages.len());
    if prior == 0 {
        return Cow::Borrowed(messages);
    }
    without_private_tools(messages, prior)
}

// 交接只改变当前执行者的输入视图。历史重读也使用这份视图，不能通过编号绕回旧执行记录。
fn restart(messages: &[Value], offset: usize, start: usize, prior: usize) -> Vec<Value> {
    let split = offset.saturating_add(start).min(messages.len());
    let mut view: Vec<_> = messages[offset..split]
        .iter()
        .filter(|m| m["role"] == "user")
        .cloned()
        .collect();
    let remaining = &messages[split..];
    view.extend_from_slice(&without_private_tools(
        remaining,
        prior.saturating_sub(split).min(remaining.len()),
    ));
    view
}

fn without_private_tools(messages: &[Value], prior: usize) -> Cow<'_, [Value]> {
    let private_call = |item: &Value| {
        item["type"] == "function_call"
            && matches!(
                item["name"].as_str(),
                Some(
                    "recall_history"
                        | "read_memory"
                        | "write_memory"
                        | "memory_update"
                        | "computer_call"
                        | "computer_tools"
                        | "computer_read_window"
                        | "computer_click"
                        | "computer_type"
                        | "computer_open"
                        | "computer_list_windows"
                        | "computer_key"
                        | "computer_scroll"
                )
            )
    };
    if !messages[..prior].iter().any(private_call) {
        return Cow::Borrowed(messages);
    }
    let mut hidden = HashSet::new();
    let mut visible = Vec::with_capacity(messages.len());
    for item in &messages[..prior] {
        if item["role"] == "user" && item.get("dogo_steer").is_none() {
            hidden.clear();
        }
        if private_call(item) {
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
        let visible = without_private_tools(&input, 5);
        let expected: Vec<_> = [0, 2, 3, 5, 6, 7].map(|i| input[i].clone()).into();
        assert_eq!(&*visible, expected.as_slice());
        assert_eq!(input[4]["output"], "private");
    }
}

#[test]
fn recalled_copies_of_private_tool_data_cannot_reenter_later_history() {
    let history = vec![
        serde_json::json!({"role":"user","content":"原问题"}),
        serde_json::json!({"type":"function_call","name":"recall_history","call_id":"id"}),
        serde_json::json!({"type":"function_call_output","call_id":"id","output":"private"}),
        serde_json::json!({"role":"user","content":"新问题"}),
    ];
    let filtered = without_private_tools(&history, 3);
    assert_eq!(&*filtered, &[history[0].clone(), history[3].clone()]);
}

#[test]
fn fresh_executor_keeps_user_steering_without_previous_thought_or_calls() {
    use serde_json::json;
    let history = vec![
        json!({"role":"user","content":"prior"}),
        json!({"role":"user","content":"goal","dogo_images":["image"]}),
        json!({"type":"function_call","name":"read_file","call_id":"x"}),
        json!({"type":"function_call_output","call_id":"x","output":"old"}),
        json!({"role":"user","dogo_steer":1,"content":"correction"}),
        json!({"type":"reasoning","content":"guess"}),
        json!({"type":"function_call","name":"read_file","call_id":"y"}),
        json!({"type":"function_call_output","call_id":"y","output":"fresh"}),
    ];
    let view = restart(&history, 1, 5, 1);
    assert_eq!(view, [1, 4, 6, 7].map(|i| history[i].clone()));
    assert_eq!(restart(&history, 1, 5, 8), view);
}
