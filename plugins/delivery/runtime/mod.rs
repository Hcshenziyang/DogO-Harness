//! 业务交付检查、独立审查与返工；安全写回仍由 project 负责。
mod completion;
mod publication;
mod review;

use dogo_agent::{ToolCall, ToolOutput};
use dogo_harness::{
    agent::{OutputCheck, Stage},
    runtime::turn::{ChildSpace, Progress, StepResult, TurnContext},
    tools::{self, TurnTools},
};
use serde_json::{Value, json};

struct Delivery {
    rule: OutputCheck,
    before: Option<std::sync::Arc<str>>,
}

/// 只给声明了检查条件的隔离回合绑定本次检查器。
pub(crate) fn attach_check(child: &mut TurnContext<'_>, stage: &Stage, space: &ChildSpace) {
    let Some(check) = stage.check.as_ref() else {
        return;
    };
    let delivery = Delivery {
        rule: check.for_handoff(),
        before: match space {
            ChildSpace::Shared => None,
            ChildSpace::Isolated { check_input, .. } => check_input.clone(),
        },
    };
    child.instructions.push_str(&format!("\n交付前必须在副本保存文件。按以下规则检查交付文件：{}。长度上限为 0 表示不限，filter 只统计匹配的字符。只修改指定文件。",json!(delivery.rule)));
    child.guard = Some(Box::new(delivery));
}

impl Delivery {
    pub(crate) fn tool_feedback(
        &self,
        tools: &TurnTools,
        call: &ToolCall,
        effect: tools::Effect,
        mut output: ToolOutput,
        mut progress: Progress,
    ) -> StepResult<(ToolOutput, Progress)> {
        if effect == tools::Effect::WriteFile
            && serde_json::from_str::<Value>(&call.arguments)
                .is_ok_and(|args| args["path"] == self.rule.path)
        {
            let (message, passed) =
                tokio::task::block_in_place(|| self.feedback(tools, output.output));
            output.output = message;
            if !passed {
                progress = Progress::Rework;
            }
        }

        Ok((output, progress))
    }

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
