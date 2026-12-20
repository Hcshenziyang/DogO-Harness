//! 本地模型补救和交付返工共用交付规则指定的返工次数。
use super::Delivery;
use dogo_agent::Finish;
use dogo_agent::{ToolCall, ToolOutput};
use dogo_ai::IncompleteReply;
use dogo_harness::{
    model::ModelRef,
    runtime::turn::{OutputGuard, Progress, StepLog, StepResult, TurnContext, TurnRunner},
    tools::Effect,
};
use serde_json::json;

impl OutputGuard for Delivery {
    fn feedback(
        &self,
        context: &TurnContext<'_>,
        call: &ToolCall,
        effect: Effect,
        output: ToolOutput,
        progress: Progress,
    ) -> StepResult<(ToolOutput, Progress)> {
        self.tool_feedback(&context.tools, call, effect, output, progress)
    }

    fn recover(
        &self,
        context: &TurnContext<'_>,
        revisions: &mut usize,
        reason: &IncompleteReply,
    ) -> Option<String> {
        if !ModelRef::parse(context.model).retry_incomplete() {
            return None;
        }
        if *revisions >= self.rule.max_revisions {
            return None;
        }
        let reason = match reason {
            IncompleteReply::Truncated => "上次回复因长度被截断",
            IncompleteReply::Empty => {
                "上次回复为空。请使用有效的 JSON 工具参数，键名和字符串用双引号，换行需转义"
            }
        };
        *revisions += 1;
        Some(format!(
            "{reason}，其中的工具没有执行。保留之前成功的操作。请先核对 {}，再继续完成未执行的操作。第 {} 次返工。",
            self.rule.path, *revisions
        ))
    }

    fn finish(
        &self,
        runner: &TurnRunner<'_>,
        context: &TurnContext<'_>,
        revisions: &mut usize,
        answer: String,
    ) -> StepResult<Finish> {
        let store = runner.store;
        let step = store.begin_step(
            runner.run_id,
            context.agent_id,
            dogo_storage::StepKind::Check,
            "check_output",
            None,
            Some(
                &json!({"stage":context.node,"path":self.rule.path,"revision":*revisions})
                    .to_string(),
            ),
        )?;
        match tokio::task::block_in_place(|| self.inspect(&context.tools)) {
            Ok(text) => {
                store.update_step(step, "completed", Some(&text))?;
                Ok(Finish::Accept(format!("{answer}\n程序检查通过 · {text}")))
            }
            Err(e) => {
                store.update_step(step, "failed", Some(&e))?;
                if *revisions >= self.rule.max_revisions {
                    return Err(format!("交付检查未通过 · {e}").into());
                }
                *revisions += 1;
                Ok(Finish::Revise(format!(
                    "程序检查未通过 · {e}。请在候选文件基础上定向修改并保存文件，随后重新检查。第 {} 次返工。",
                    *revisions
                )))
            }
        }
    }
}
