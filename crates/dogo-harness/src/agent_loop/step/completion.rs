//! 本地模型补救和交付返工共享同一份修订额度，独立取证保留单独的纠错机会。
use super::{
    Session, StepPolicy, StepResult,
    policy::{Budget, Phase},
};
use crate::model::ModelRef;
use crate::steps::StepLog;
use dogo_agent::Finish;
use dogo_ai::IncompleteReply;
use serde_json::json;
use std::sync::atomic::Ordering;

impl Session<'_, '_, '_> {
    pub(super) fn recover_local(
        &mut self,
        policy: &StepPolicy,
        reason: &IncompleteReply,
    ) -> Option<String> {
        if !ModelRef::parse(self.context.model).retry_incomplete() {
            return None;
        }
        // 独立审查取证最多重试一次，且必须为裁决和父会话汇总各留一步。
        if matches!(&policy.phase, Phase::Review(r) if r.collecting())
            && self.progress.evidence_errors == 0
            && policy.budget.room_for_verdict()
            && self.runner.remaining_steps.load(Ordering::Relaxed) >= 3
        {
            self.progress.evidence_errors += 1;
            return Some("上次取证回复为空或被截断，未执行工具。请只调用一次 record_evidence。使用简短的连续原文，核对 id，按 JSON 格式提交，不要重复读取或提前裁决。".into());
        }
        let delivery = self.context.delivery.as_ref()?;
        if policy.budget.last() || self.revisions >= delivery.rule.max_revisions {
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
            "{reason}，其中的工具没有执行。保留之前成功的操作。请先核对 {}，用较短的写入或分段 edit_file 完成，结束后只给一句交接。第 {} 次返工。",
            delivery.rule.path, self.revisions
        ))
    }

    pub(super) fn check_delivery(&mut self, budget: Budget, answer: String) -> StepResult<Finish> {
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
                // 末步只允许交接，余量不足以修复并交接时直接报告失败。
                if self.revisions >= delivery.rule.max_revisions || !budget.room_for_verdict() {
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
