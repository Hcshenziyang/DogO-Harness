//! 在已经授权的当前历史内提供摘要定位和原记录重读。
use crate::events::step_log::StepLog;
use crate::runtime::turn::StepResult;
use crate::runtime::turn::{TurnContext, TurnRunner};
use dogo_agent::{MessageHistory, ToolCall, ToolOutput};
use dogo_ai::assistant_text;
use serde_json::json;

impl TurnRunner<'_> {
    pub fn recall_history(
        &self,
        context: &TurnContext<'_>,
        history: &MessageHistory,
        call: &ToolCall,
    ) -> StepResult {
        let args: serde_json::Value = serde_json::from_str(&call.arguments)?;
        let record = args["record"].as_u64().unwrap_or(0) as usize;
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let visible = super::model_history(context, history.messages());
        let found = record
            .checked_sub(1)
            .and_then(|i| visible.get(i))
            .and_then(visible_record);
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Tool,
            "recall_history",
            Some(&call.call_id),
            Some(&call.arguments),
        )?;
        let result = if let Some((role, text)) = found {
            let content = text.chars().skip(offset).take(4096).collect::<String>();
            ToolOutput::completed(call, json!({"role":role,"record":record,"offset":offset,"text":content,"length":text.chars().count()}).to_string())
        } else {
            ToolOutput::failed(call, "没有可见的原文")
        };
        self.store.update_step(step, result.status.as_str(), None)?;
        Ok(dogo_agent::Decision::Results(vec![result]))
    }
}

pub(crate) fn visible_record(item: &serde_json::Value) -> Option<(&'static str, String)> {
    if item["role"] == "user" {
        return Some(("用户", item["content"].as_str()?.into()));
    }
    if item["type"] == "function_call_output" {
        return Some(("工具", item["output"].as_str()?.into()));
    }
    assistant_text(item).map(|s| ("助手", s))
}
