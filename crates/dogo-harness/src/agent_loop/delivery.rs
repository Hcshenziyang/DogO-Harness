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
        let text = tools.delivery_text(&self.rule.path);
        let check = text
            .as_deref()
            .map_err(Clone::clone)
            .and_then(|body| self.rule.evaluate(body, self.before.as_deref()));
        let passed = check.is_ok();
        let outcome = match check {
            Ok(report) => json!({"result":result,"check_passed":true,"check":report,
                "next":"检查已通过。完成本步骤后用一句话交接，由后续步骤复核。"}),
            Err(reason) => json!({"result":result,"check_passed":false,"check":reason,
                "old_text":text.as_ref().ok().map(|s|self.rule.anchors(s)),
                "next":"按失败原因修复候选文件再交接。old_text 提供可用于 edit_file 定位的唯一片段。"}),
        };
        (outcome.to_string(), passed)
    }
}
