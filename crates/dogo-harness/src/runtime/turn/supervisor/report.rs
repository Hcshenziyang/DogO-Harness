//! 执行侧先校验报告，校验失败不向调度者提交原文或错误片段。
use super::{
    MessageHistory, Report, Result, Supervisor, ToolCall, ToolOutput, TurnContext, TurnRunner,
    Value, json,
};
use crate::tools::{Effect, ToolResult};
use aho_corasick::AhoCorasick;
use dogo_agent::ToolStatus;
use serde::{Deserialize, Serialize};

/// 执行侧的临时回执。正文仅送给无工具的执行者核对，不进入持久化状态或调度请求。
#[derive(Serialize)]
pub(in crate::runtime::turn) struct Evidence {
    batch: usize,
    tool: String,
    /// 给执行侧区分同名工具核对的文件。绝不夹带命令参数、截图或凭证。
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    status: &'static str,
    output: String,
    truncated: bool,
}

impl Evidence {
    pub(super) fn collect(
        state: &mut super::State,
        receipts: &mut Vec<Self>,
        calls: &[ToolCall],
        results: &[ToolResult],
    ) {
        let mut changed = false;
        let mut command = None;
        for (index, r) in results.iter().enumerate() {
            if r.output.status == ToolStatus::NotExecuted {
                continue;
            }
            state.uncertain |= r.output.status == ToolStatus::Unknown;
            if r.effect == Effect::Command {
                command = Some(index);
            } else if !r.effect.is_read() {
                changed = true;
            }
        }
        // 写入回执证明动作已执行，不能直接证明符合验收条件。写入前的证据一并失效。
        state.critical |= changed || command.is_some();
        if changed || command.is_some() {
            receipts.clear();
        }
        if changed || state.uncertain {
            return;
        }
        // 命令独占执行，可能改变工作区。同一批命令之前的回读不可证明最新状态。
        for (call, result) in calls.iter().zip(results).skip(command.unwrap_or(0)) {
            let output = &result.output;
            if !matches!(output.status, ToolStatus::Completed | ToolStatus::Failed)
                || output.output.contains(";base64,")
                || output.output.contains('\0')
                || output.output.trim().is_empty()
            {
                continue;
            }
            let excerpt: String = output.output.chars().take(1600).collect();
            if receipts.len() == 8 {
                receipts.remove(0);
            }
            receipts.push(Self {
                batch: state.batches,
                tool: call.name.clone(),
                path: if matches!(result.effect, Effect::ReadFile | Effect::Search) {
                    serde_json::from_str::<Value>(&call.arguments)
                        .ok()
                        .and_then(|args| {
                            args["path"]
                                .as_str()
                                .filter(|s| s.len() <= 1024)
                                .map(str::to_owned)
                        })
                } else {
                    None
                },
                status: output.status.as_str(),
                truncated: excerpt.len() < output.output.len(),
                output: excerpt,
            });
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    Passed,
    Failed,
    Unverified,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    status: Status,
    evidence_batches: Vec<usize>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Verification {
    status: Status,
    evidence_batches: Vec<usize>,
    batch: usize,
    revision: usize,
}

impl Verification {
    pub(super) fn unverified(state: &super::State) -> Self {
        Self {
            status: Status::Unverified,
            evidence_batches: Vec::new(),
            batch: state.batches,
            revision: state.revision,
        }
    }

    /// 只允许引用执行侧实际提供的批次。伪造编号、缺少回执或有未知结果时，不能标记通过。
    pub(super) fn checked(text: &str, state: &super::State, receipts: &[Evidence]) -> Result<Self> {
        let mut claim: Claim = serde_json::from_str(super::unfence(text))?;
        let mut result = Self::unverified(state);
        claim.evidence_batches.sort_unstable();
        claim.evidence_batches.dedup();
        if claim.status == Status::Unverified
            || state.uncertain
            || claim.evidence_batches.is_empty()
            || claim
                .evidence_batches
                .iter()
                .any(|&n| !receipts.iter().any(|r| r.batch == n))
        {
            return Ok(result);
        }
        if claim.status == Status::Passed
            && (state.failures > 0
                || claim.evidence_batches.last() != Some(&state.batches)
                || receipts
                    .iter()
                    .any(|r| claim.evidence_batches.contains(&r.batch) && r.status != "completed"))
        {
            return Ok(result);
        }
        result.status = claim.status;
        result.evidence_batches = claim.evidence_batches;
        Ok(result)
    }
}

impl Report {
    // 验收条件和续办目标只在执行请求中拼接，不一定存在于历史记录里。
    pub(super) fn for_task(
        text: &str,
        ctx: &TurnContext<'_>,
        instructions: &str,
        history: &[Value],
        extra: &[Value],
    ) -> Result<Self> {
        Self::checked(
            text,
            &[
                instructions,
                &ctx.task_goal,
                ctx.acceptance.as_deref().unwrap_or_default(),
            ],
            history,
            extra,
        )
    }

    pub(super) fn checked(
        text: &str,
        protected: &[&str],
        history: &[Value],
        extra: &[Value],
    ) -> Result<Self> {
        let r: Self = serde_json::from_str(super::unfence(text))?;
        let mut fields = vec![&r.progress, &r.evidence, &r.next];
        if r.entries.len() > 12
            || r.entries
                .iter()
                .any(|entry| entry.note.trim().is_empty() || entry.records.len() > 16)
        {
            return Err("交接条目无效".into());
        }
        fields.extend(r.entries.iter().map(|entry| &entry.note));
        if r.progress.trim().is_empty()
            || fields
                .iter()
                .any(|s| s.chars().count() > 320 || s.contains(";base64,") || s.contains('\0'))
        {
            return Err("汇报为空、超长或包含二进制数据".into());
        }
        // 检查逐字引用。只给短报告建立匹配索引，历史只在执行侧扫描一次。
        // 这是防止误贴原文的措施，语义转述仍应遵循汇报协议。
        let mut snippets = Vec::new();
        for field in fields {
            let chars = field.trim().chars().collect::<Vec<_>>();
            if chars.len() >= 6 {
                snippets.extend(
                    chars
                        .windows(12.min(chars.len()))
                        .map(|s| s.iter().collect::<String>()),
                );
            }
        }
        if !snippets.is_empty() {
            let matcher = AhoCorasick::new(snippets)?;
            if protected.iter().any(|value| matcher.is_match(value))
                || history.iter().chain(extra).any(|m| {
                    ["content", "output", "arguments", "call_id"]
                        .iter()
                        .any(|&key| m.get(key).is_some_and(|v| contains(&matcher, v)))
                })
            {
                return Err("汇报含原文，请改用结论与步骤编号".into());
            }
        }
        Ok(r)
    }
}

fn contains(matcher: &AhoCorasick, v: &Value) -> bool {
    match v {
        Value::String(s) => matcher.is_match(s),
        Value::Array(items) => items.iter().any(|item| contains(matcher, item)),
        Value::Object(o) => o.values().any(|item| contains(matcher, item)),
        _ => false,
    }
}

impl Supervisor {
    pub(in crate::runtime::turn) fn voluntary(
        &mut self,
        runner: &TurnRunner<'_>,
        ctx: &TurnContext<'_>,
        history: &MessageHistory,
        calls: &[ToolCall],
    ) -> Result<Vec<ToolOutput>> {
        if let [call] = calls
            && let Ok(report) = Report::for_task(
                &call.arguments,
                ctx,
                &ctx.instructions,
                history.messages(),
                &[],
            )
            && report.entries.is_empty()
        {
            self.state.rejected_reports = 0;
            self.state.pending = Some("executor_report".into());
            self.state.report = Some(report);
            self.save(runner, json!({"event":"report","report":self.state.report}))?;
            return Ok(vec![ToolOutput::completed(
                call,
                "已提交进展，下一步核对调度结果。",
            )]);
        }
        self.state.rejected_reports += 1;
        if self.state.rejected_reports >= 3 {
            return Err("多次无效调度汇报，已停止重试".into());
        }
        Ok(calls
            .iter()
            .map(|call| {
                ToolOutput::not_executed(
                    call,
                    "汇报必须单独调用，仅提交简短结论和步骤编号，不能复制原文。",
                )
            })
            .collect())
    }
}
