//! 候选交付检查。验证器只接收文本，权限、文件读取和模型反馈在这里连接。
use crate::{agent::OutputCheck, tools::TurnTools};
use serde_json::json;
use std::sync::Arc;

/// 候选文件一旦有交付规则，就把本步原文和规则一起传递。未定义规则的回合没有验收状态。
pub(super) struct Delivery {
    pub rule: OutputCheck,
    pub before: Option<Arc<str>>,
}

impl Delivery {
    pub fn inspect(&self, tools: &TurnTools) -> Result<String, String> {
        self.rule.evaluate(
            &tools.delivery_text(&self.rule.path)?,
            self.before.as_deref(),
        )
    }
    pub fn feedback(&self, tools: &TurnTools, result: String) -> (String, bool) {
        let check = self.inspect(tools);
        let passed = check.is_ok();
        let report = check.unwrap_or_else(|reason| reason);
        let outcome = json!({"result":result,"check_passed":passed,"check":report});
        (outcome.to_string(), passed)
    }
}
