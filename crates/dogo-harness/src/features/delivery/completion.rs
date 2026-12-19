//! 本地模型补救和交付返工共用交付规则指定的返工次数。
use crate::events::step_log::StepLog;
use crate::model::ModelRef;
use crate::runtime::turn::step::{Session, StepResult};
use dogo_agent::Finish;
use dogo_ai::IncompleteReply;
use serde_json::json;

impl Session<'_, '_, '_> {
    pub(crate) fn recover_local(&mut self, reason: &IncompleteReply) -> Option<String> {
        if !ModelRef::parse(self.context.model).retry_incomplete() {
            return None;
        }
        let delivery = self.context.delivery.as_ref()?;
        if self.revisions >= delivery.rule.max_revisions {
            return None;
        }
        let reason = match reason {
            IncompleteReply::Truncated => "上次回复因长度被截断",
            IncompleteReply::Empty => {
                "上次回复为空。请使用有效的 JSON 工具参数，键名和字符串用双引号，换行需转义"
            }
        };
        self.revisions += 1;
        Some(format!(
            "{reason}，其中的工具没有执行。保留之前成功的操作。请先核对 {}，再继续完成未执行的操作。第 {} 次返工。",
            delivery.rule.path, self.revisions
        ))
    }

    pub(crate) fn check_delivery(&mut self, answer: String) -> StepResult<Finish> {
        let context = &self.context;
        let Some(delivery) = &context.delivery else {
            return Ok(Finish::Accept(answer));
        };
        let store = self.runner.store;
        let step = store.begin_step(
            self.runner.run_id,
            context.agent_id,
            crate::store::StepKind::Check,
            "check_output",
            None,
            Some(
                &json!({"stage":context.node,"path":delivery.rule.path,"revision":self.revisions})
                    .to_string(),
            ),
        )?;
        match tokio::task::block_in_place(|| delivery.inspect(&context.tools)) {
            Ok(text) => {
                store.update_step(step, "completed", Some(&text))?;
                Ok(Finish::Accept(format!("{answer}\n程序检查通过 · {text}")))
            }
            Err(e) => {
                store.update_step(step, "failed", Some(&e))?;
                if self.revisions >= delivery.rule.max_revisions {
                    return Err(format!("交付检查未通过 · {e}").into());
                }
                self.revisions += 1;
                Ok(Finish::Revise(format!(
                    "程序检查未通过 · {e}。请在候选文件基础上定向修改并保存文件，随后重新检查。第 {} 次返工。",
                    self.revisions
                )))
            }
        }
    }
}
