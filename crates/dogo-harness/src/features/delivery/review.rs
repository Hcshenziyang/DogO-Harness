//! 审查先确认已完整读取当前版本，再提交裁决。具体审查标准由任务或技能提供。
use crate::events::step_log::StepLog;
use crate::runtime::turn::step::StepResult;
use crate::runtime::turn::{TurnContext, TurnRunner};
use crate::tools::ToolSnapshot;
use dogo_agent::{Decision, ToolCall};
use dogo_ai::assistant_text;
use serde::Deserialize;
use serde_json::{Value, json};

const VERDICTS: [&str; 3] = ["approve", "reject", "request_changes"];

pub(crate) enum Review {
    Reading(Vec<String>),
    Inspecting,
    VerdictOnly,
}

impl Review {
    pub(crate) fn prepare(context: &TurnContext<'_>, snapshot: &ToolSnapshot) -> StepResult<Self> {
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
            return Ok(Self::Reading(unread));
        }
        let independent = context
            .tools
            .temporary
            .as_ref()
            .is_some_and(|r| r.independent_review);
        let inspected = context.pending.as_ref().is_some_and(|pending| {
            tokio::task::block_in_place(|| pending.inspected(&context.tools))
        });
        Ok(if independent || inspected {
            Self::VerdictOnly
        } else {
            Self::Inspecting
        })
    }

    pub(crate) fn configure(&self, instructions: &mut String, definitions: &mut Vec<Value>) {
        match self {
            Self::Reading(unread) => {
                instructions.push_str(&format!(
                    "\n请先用 read_file 不带行号完整读取以下待审文件 {}。",
                    json!(unread)
                ));
                return;
            }
            Self::VerdictOnly => {
                definitions.clear();
                instructions.push_str("\n本版改动已经读完。现在仅调用 review_changes 提交裁决。");
            }
            Self::Inspecting => instructions.push_str("\n请核对候选文件和检查结果。"),
        }
        instructions.push_str("\n单独调用 review_changes 结束审查。通过用 approve，需要返工用 request_changes，拒绝用 reject。summary 说明依据和结论。");
        definitions.push(json!({
            "type":"function","name":"review_changes","description":"提交对当前候选副本的最终审查结论。通过后仍须完成全部核验。",
            "parameters":{"type":"object","properties":{
                "verdict":{"type":"string","enum":VERDICTS},
                "summary":{"type":"string"}
            },"required":["verdict","summary"],"additionalProperties":false}
        }));
    }
}

impl TurnRunner<'_> {
    pub(crate) fn review_result(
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
                && VERDICTS.contains(&d.verdict.as_str())
                && (unread.is_empty() || d.verdict == "reject")
        });
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Review,
            "review_changes",
            None,
            valid.as_ref().map(|decision| decision.verdict.as_str()),
        )?;
        let Some(decision) = valid else {
            let text = output.iter().find_map(assistant_text).unwrap_or_default();
            let reason = if unread.is_empty() {
                format!(
                    "缺少有效的审查裁决，停止写回。{}",
                    text.chars().take(1024).collect::<String>()
                )
            } else {
                format!("尚未完整读取待审文件 {}，停止写回", json!(unread))
            };
            self.store.update_step(step, "failed", Some(&reason))?;
            return Err(reason.into());
        };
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
