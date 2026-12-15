//! 审查按读取、取证、裁决顺序推进。给模型的说明、可选结论和服务端校验使用同一状态。
use super::{
    Decision, StepProgress, StepResult, ToolCall, ToolOutput, ToolSnapshot, TurnContext,
    TurnRunner, policy::Budget,
};
use crate::steps::StepLog;
use dogo_ai::assistant_text;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) enum Review {
    Reading(Vec<String>),
    Collect,
    Verdict {
        independent: bool,
        exclusive: bool,
        conflict: bool,
    },
}

impl TurnContext<'_> {
    pub(super) fn independent_review(&self) -> bool {
        self.review
            && self
                .tools
                .temporary
                .as_ref()
                .is_some_and(|r| r.independent_review)
    }
}

impl Review {
    pub fn collecting(&self) -> bool {
        matches!(self, Self::Collect)
    }
    pub fn exclusive(&self) -> bool {
        matches!(
            self,
            Self::Verdict {
                exclusive: true,
                ..
            }
        )
    }
    pub fn independent(&self) -> bool {
        matches!(
            self,
            Self::Verdict {
                independent: true,
                ..
            }
        )
    }

    pub fn prepare(
        context: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        budget: Budget,
    ) -> StepResult<Self> {
        let unread = if context.review_files.is_empty() {
            Vec::new()
        } else if snapshot.source().is_none() {
            return Err("缺少待审文件的读取权限，停止写回".into());
        } else {
            tokio::task::block_in_place(|| {
                context
                    .review_files
                    .iter()
                    .filter(|path| !context.tools.inspected(path))
                    .cloned()
                    .collect::<Vec<_>>()
            })
        };

        if !unread.is_empty() {
            let names = json!(unread);
            if context.evidence.is_some() {
                return Err("取证后待审文件版本变化，停止写回".into());
            }
            if budget.last() {
                return Err(format!("未能完整读取待审文件 {names}，停止写回").into());
            }

            return Ok(Self::Reading(unread));
        }
        let independent = context.independent_review();
        if independent && context.evidence.is_none() {
            if budget.last() {
                return Err("未能在步数上限内完成取证和裁决，停止写回".into());
            }
            return Ok(Self::Collect);
        }
        let exclusive = independent
            || context.pending.as_ref().is_some_and(|pending| {
                tokio::task::block_in_place(|| pending.inspected(&context.tools))
            });
        Ok(Self::Verdict {
            independent,
            exclusive,
            conflict: context.evidence.as_ref().is_some_and(|e| e.inconsistent),
        })
    }

    pub fn configure(&self, instructions: &mut String, definitions: &mut Vec<Value>) {
        match self {
            Self::Reading(unread) => {
                let names = json!(unread);
                instructions.push_str(&format!(
                    "\n请先用 read_file 不带行号完整读取以下待审文件 {names}。"
                ));
            }
            Self::Collect => {
                instructions.push_str("\n当前只核实事实。单独调用 record_evidence。选择最能对照用户要求的片段，每项填本版方括号里的编号 id 和紧随该编号的短原文 quote。不得照搬旧版编号或跨片段摘录。只依据文中明确交代的事实，不得替作者编造理由消除冲突。不要提前作出裁决。");
                definitions.clear();
                definitions.push(crate::agent_loop::evidence::schema());
            }
            Self::Verdict {
                independent,
                exclusive,
                conflict,
            } => {
                instructions.push_str("\n请核对候选文件和检查结果。读完后必须以一次独立的 review_changes 工具调用结束，verdict 为 approve、reject 或 request_changes，summary 同时写明依据和最终答复。不要输出普通文字或函数调用示例。");
                if *exclusive && !independent {
                    definitions.clear();
                    instructions
                        .push_str("\n本版改动已经读完。现在仅调用 review_changes 提交裁决。");
                }
                if *independent {
                    definitions.clear();
                    instructions.push_str("\n说明判断及必要的最小修改，程序会另附已核对的原文依据。不要编写片段编号或复述其他人的意见。");
                }
                let verdicts = if *conflict {
                    instructions.push_str("\n取证发现尚未解决的冲突，不能通过。可修正的问题必须用 request_changes 指出具体改法，无法修复才选 reject。");
                    json!(["request_changes", "reject"])
                } else {
                    json!(["approve", "reject", "request_changes"])
                };
                definitions.push(json!({
                "type":"function","name":"review_changes","description":"提交对当前候选副本的最终审查结论。通过后仍须完成全部核验。单独调用此工具结束任务。",
                "parameters":{"type":"object","properties":{"verdict":{"type":"string","enum":verdicts},"summary":{"type":"string"}},"required":["verdict","summary"],"additionalProperties":false}
            }));
            }
        }
    }
}

impl TurnRunner<'_> {
    pub(super) fn record_evidence(
        &self,
        context: &mut TurnContext<'_>,
        failures: &mut StepProgress,
        call: &ToolCall,
        budget: Budget,
    ) -> StepResult {
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Check,
            "record_evidence",
            Some(&call.call_id),
            None,
        )?;
        let checked = tokio::task::block_in_place(|| {
            crate::agent_loop::evidence::Evidence::parse(&call.arguments, context)
        });
        let result = match checked {
            Ok(evidence) => {
                let report = evidence.report().to_owned();
                self.store.update_step(step, "completed", Some(&report))?;
                context.evidence = Some(evidence);
                json!({"quotes_matched":true,"report":report,"next":"引文已匹配本版原文。请自行核对它们是否支持判断，再单独调用 review_changes 提交裁决。"})
            }
            Err(reason) => {
                self.store.update_step(step, "failed", Some(&reason))?;
                failures.evidence_errors += 1;
                if failures.evidence_errors >= 3 || !budget.room_for_verdict() {
                    return Err(reason.into());
                }
                json!({"error":reason,"next":"请重新对照本版编号和短原文后调用 record_evidence。"})
            }
        };
        Ok(Decision::Results(vec![ToolOutput::new(
            call,
            result.to_string(),
        )]))
    }

    pub(super) fn review_result(
        &self,
        context: &TurnContext<'_>,
        review: &Review,
        output: &[Value],
        calls: &[ToolCall],
    ) -> StepResult {
        let unread = match review {
            Review::Reading(items) => items.as_slice(),
            _ => &[],
        };
        let conflict = matches!(review, Review::Verdict { conflict: true, .. });
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Verdict {
            verdict: String,
            summary: String,
        }
        let parsed = match calls {
            [call] if call.name == "review_changes" => {
                serde_json::from_str::<Verdict>(&call.arguments).ok()
            }
            _ => None,
        };
        let valid = parsed.filter(|d| {
            !d.summary.trim().is_empty()
                && ["approve", "reject", "request_changes"].contains(&d.verdict.as_str())
                && (unread.is_empty() || d.verdict == "reject")
                && (!conflict || d.verdict != "approve")
        });
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Review,
            "review_changes",
            None,
            valid.as_ref().map(|decision| decision.verdict.as_str()),
        )?;
        let Some(mut decision) = valid else {
            let text = output.iter().find_map(assistant_text).unwrap_or_default();
            let reason = if conflict {
                "独立审查已记录冲突，未收到有效的修改要求或拒绝裁决，停止写回".into()
            } else if unread.is_empty() {
                format!(
                    "缺少有效的独立审查裁决，停止写回。{}",
                    text.chars().take(1024).collect::<String>()
                )
            } else {
                format!("尚未完整读取待审文件 {}，停止写回", json!(unread))
            };
            self.store.update_step(step, "failed", Some(&reason))?;
            return Err(reason.into());
        };
        if let Some(evidence) = &context.evidence {
            decision
                .summary
                .push_str(&format!("\n{}", evidence.report()));
        }
        let approved = decision.verdict == "approve";
        let label = match decision.verdict.as_str() {
            "approve" => "通过",
            "reject" => "拒绝",
            _ => "要求修改",
        };
        let note = format!("{label} · {}", decision.summary);
        self.store.update_step(
            step,
            if approved { "completed" } else { "failed" },
            Some(&note),
        )?;
        if !approved {
            return Err(note.into());
        }
        Ok(Decision::Answer(decision.summary))
    }
}
