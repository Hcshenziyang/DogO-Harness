//! 在已经授权的当前历史内提供摘要定位和原记录重读。
use crate::events::step_log::StepLog;
use crate::runtime::turn::StepResult;
use crate::runtime::turn::{TurnContext, TurnRunner};
use dogo_agent::{ToolCall, ToolOutput};
use dogo_ai::assistant_text;
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet};

/// 每次重读都可能引用之前的重读结果。按当前视图中的原编号追踪这些副本，
/// 只替换已失效的回执正文，保留调用配对和其他批次的新工作。
pub(crate) fn restrict_recalls(
    view: &mut Cow<'_, [Value]>,
    mut allowed: impl FnMut(usize) -> bool,
) {
    let mut hidden = HashSet::new();
    let mut pending = HashSet::new();
    // 旧轮及断点中的重读已由 without_private_tools 移除。
    let start = view
        .iter()
        .rposition(|m| m["role"] == "user" && m.get("dogo_steer").is_none())
        .unwrap_or(0);
    for (index, item) in view.iter().enumerate().skip(start) {
        if item["type"] == "function_call" && item["name"] == "recall_history" {
            let Some(id) = item["call_id"].as_str() else {
                continue;
            };
            let args =
                serde_json::from_str::<Value>(item["arguments"].as_str().unwrap_or_default())
                    .unwrap_or_default();
            let record = args["record"].as_u64().unwrap_or_default() as usize;
            let revoked = if args["scope"] == "handoff" {
                !allowed(record)
            } else {
                hidden.contains(&record)
            };
            if revoked {
                pending.insert(id);
            }
        } else if item["type"] == "function_call_output"
            && item["call_id"]
                .as_str()
                .is_some_and(|id| pending.remove(id))
            && item["output"].as_str().is_some_and(|body| {
                serde_json::from_str::<Value>(body).is_ok_and(|r| r["text"].is_string())
            })
        {
            hidden.insert(index + 1);
        }
    }
    for record in hidden {
        let output = &mut view.to_mut()[record - 1];
        output["output"] = json!("交接材料已不在当前范围内");
        output["dogo_withheld"] = json!(true);
    }
}

impl TurnRunner<'_> {
    pub fn recall_history(
        &self,
        context: &TurnContext<'_>,
        call: &ToolCall,
        args: &serde_json::Value,
        found: Option<(&'static str, String)>,
    ) -> StepResult {
        let record = args["record"].as_u64().unwrap_or(0) as usize;
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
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

pub fn visible_record(item: &serde_json::Value) -> Option<(&'static str, String)> {
    if item["role"] == "user" {
        return Some(("用户", item["content"].as_str()?.into()));
    }
    if item["type"] == "function_call_output" && item["dogo_withheld"] != true {
        return Some(("工具", item["output"].as_str()?.into()));
    }
    assistant_text(item).map(|s| ("助手", s))
}

#[test]
fn restrict_only_copies_of_withdrawn_records_and_preserve_numbering() {
    let mut history = vec![json!({"role":"user","content":"目标"})];
    let mut append = |scope, record: usize, text| {
        let args = json!({"scope":scope,"record":record});
        history.push(json!({"type":"function_call","name":"recall_history","call_id":"same","arguments":args.to_string()}));
        history.push(json!({"type":"function_call_output","call_id":"same","output":json!({"text":text}).to_string()}));
    };
    append("handoff", 7, "撤回");
    append("handoff", 3, "保留");
    append("context", 3, "撤回副本");
    append("context", 5, "保留副本");
    append("context", 7, "撤回二次副本");
    history.push(json!({"role":"user","dogo_steer":1,"content":"改口"}));
    let mut view: Cow<'_, [Value]> = Cow::Borrowed(&history);
    restrict_recalls(&mut view, |id| id == 3);
    for (i, original) in history.iter().enumerate() {
        if [3, 7, 11].contains(&(i + 1)) {
            assert!(visible_record(&view[i]).is_none());
            assert!(original["output"].as_str().unwrap().contains("撤回"));
        } else {
            assert_eq!(&view[i], original);
        }
    }
    let request = json!(super::window::for_model(&view, "model", 0, true).0).to_string();
    assert!(!request.contains("撤回") && !request.contains("dogo_withheld"));
    assert!(request.contains("保留副本"));
}
