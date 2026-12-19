//! 业务交付检查、独立审查与返工；安全写回仍由 project 负责。
mod completion;
mod review;

use crate::{agent::OutputCheck, tools::TurnTools};
pub(crate) use review::Review;
use serde_json::json;
use std::sync::Arc;

/// 候选文件一旦有交付规则，就把本步原文和规则一起传递。未定义规则的回合没有验收状态。
pub(crate) struct Delivery {
    pub(crate) rule: OutputCheck,
    pub(crate) before: Option<Arc<str>>,
}

impl Delivery {
    pub(crate) fn inspect(&self, tools: &TurnTools) -> Result<String, String> {
        self.rule.evaluate(
            &tools.delivery_text(&self.rule.path)?,
            self.before.as_deref(),
        )
    }
    pub(crate) fn feedback(&self, tools: &TurnTools, result: String) -> (String, bool) {
        let check = self.inspect(tools);
        let passed = check.is_ok();
        let report = check.unwrap_or_else(|reason| reason);
        let outcome = json!({"result":result,"check_passed":passed,"check":report});
        (outcome.to_string(), passed)
    }
}
