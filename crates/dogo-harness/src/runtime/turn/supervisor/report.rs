//! 执行侧先校验报告，校验失败不向调度者提交原文或错误片段。
use super::{
    MessageHistory, Report, Result, Supervisor, ToolCall, ToolOutput, TurnContext, TurnRunner,
    Value, json,
};
use crate::tools::{Effect, ToolResult};
use dogo_agent::ToolStatus;
use serde::{Deserialize, Serialize};

/// 仅用于收批后的调度频率。命令照常审批、执行和记账，执行前断点也照常标记可能有副作用。
fn local_command(call: &ToolCall, result: &ToolResult, status: ToolStatus) -> Option<String> {
    if result.effect != Effect::Command
        || result.output.status != status
        || call.call_id.is_empty()
        || result.output.call_id != call.call_id
        || call.name != crate::tools::RUN_COMMAND
    {
        return None;
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Query {
        command: String,
        #[serde(default)]
        host_access: bool,
    }
    let query: Query = serde_json::from_str(&call.arguments).ok()?;
    (!query.host_access).then_some(query.command)
}

/// 整条匹配，不接受任意路径、选项、重定向或复合命令。
pub(super) fn completed_query(call: &ToolCall, result: &ToolResult) -> bool {
    let Some(command) = local_command(call, result, ToolStatus::Completed) else {
        return false;
    };
    matches!(
        command.as_str(),
        "pwd"
            | "ls"
            | "ls -l"
            | "ls -a"
            | "ls -la"
            | "ls -al"
            | "git branch"
            | "git branch --list"
            | "git branch --show-current"
            | "git branch -a"
            | "git branch --all"
            | "git branch -r"
            | "git branch --remotes"
            | "git branch -vv"
            | "git branch -vv --all"
            | "git branch --all -vv"
            | "git branch -a -vv"
            | "git branch -vv -a"
            | "git branch -a --no-color"
            | "git branch --no-color -a"
            | "git status"
            | "git status -s"
            | "git status -sb"
            | "git status --short"
            | "git status --short --branch"
            | "git status --porcelain"
            | "git status --porcelain=v1 -b"
            | "git worktree list"
            | "git worktree list --porcelain"
            | "git rev-parse --abbrev-ref HEAD"
            | "git symbolic-ref --short HEAD"
    ) && serde_json::from_str::<Value>(&result.output.output).is_ok_and(|receipt| {
        receipt["success"] == true
            && receipt["exit_code"] == 0
            && receipt["truncated"] == false
            && receipt["stdout"].is_string()
            && receipt["stderr"] == ""
    })
}

/// Git 在切换前已明确拒绝占用其他工作树的分支。失败仍照实上报，不能据此重试或判定成功。
pub(super) fn confirmed_blocker(call: &ToolCall, result: &ToolResult) -> bool {
    let Some(command) = local_command(call, result, ToolStatus::Failed) else {
        return false;
    };
    let Some(target) = command
        .strip_prefix("git switch ")
        .or_else(|| command.strip_prefix("git checkout "))
    else {
        return false;
    };
    // 仅这一种后置检查会在切换失败时由 shell 短路。其他复合命令可能已经产生副作用。
    let target = target.strip_suffix(" && git status -sb").unwrap_or(target);
    // 仅剥掉成对的最外层引号。分支名仍须通过下面的字符检查。
    let target = target
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| target.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(target);
    if target.starts_with('-')
        || target.contains("..")
        || !target.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with(".lock")
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
    {
        return false;
    }
    let Ok(receipt) = serde_json::from_str::<Value>(&result.output.output) else {
        return false;
    };
    if receipt["success"] != false
        || receipt["exit_code"] != 128
        || receipt["truncated"] != false
        || receipt["stdout"] != ""
    {
        return false;
    }
    let Some(error) = receipt["stderr"].as_str() else {
        return false;
    };
    let line = error.strip_suffix('\n').unwrap_or(error);
    let Some(reason) = line
        .strip_prefix("fatal: '")
        .and_then(|s| s.strip_prefix(target))
    else {
        return false;
    };
    reason
        .strip_prefix("' is already used by worktree at '")
        .or_else(|| reason.strip_prefix("' is already checked out at '"))
        .and_then(|path| path.strip_suffix('\''))
        .is_some_and(|path| {
            path.starts_with('/') && path.len() > 1 && !path.contains(['\'', '\n', '\r', '\0'])
        })
}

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
    /// 最新命令会使旧的核验回执失效，但核验者仍需知道本次分工实际动过哪些文件。
    /// 仅记录本地工具的操作对象与状态，不泄露替换内容、命令参数或其他执行者的记录。
    /// 这些旁证不参与 evidence_batches 白名单，不能单独证明改动正确。
    pub(in crate::runtime::turn) fn record_checks(
        checks: &mut Vec<Value>,
        batch: usize,
        calls: &[ToolCall],
        results: &[ToolResult],
        goal: &str,
    ) {
        for (call, result) in calls.iter().zip(results) {
            if result.effect.is_read()
                || result.output.status == ToolStatus::NotExecuted
                || result.output.call_id != call.call_id
            {
                continue;
            }
            let mut fact =
                json!({"batch":batch,"tool":call.name,"status":result.output.status.as_str()});
            if matches!(result.effect, Effect::WriteFile | Effect::Relocate)
                && let Ok(args) = serde_json::from_str::<Value>(&call.arguments)
                && let Some(path) = args["path"].as_str().filter(|p| p.len() <= 1024)
            {
                fact["path"] = json!(path);
            }
            if let Some(command) = local_command(call, result, ToolStatus::Completed)
                && !command.is_empty()
                && !command.contains('`')
                && goal.contains(&format!("`{command}`"))
            {
                fact["matches_quoted_command_in_goal"] = json!(true);
                if let Ok(output) = serde_json::from_str::<Value>(&result.output.output)
                    && let (Some(code), Some(success)) =
                        (output["exit_code"].as_i64(), output["success"].as_bool())
                {
                    fact["exit_code"] = json!(code);
                    fact["success"] = json!(success);
                }
            }
            if checks.len() == 12 {
                checks.remove(0);
            }
            checks.push(fact);
        }
    }

    pub(super) fn collect(
        state: &mut super::State,
        receipts: &mut Vec<Self>,
        calls: &[ToolCall],
        results: &[ToolResult],
    ) {
        let mut changed = false;
        let mut command = None;
        for (index, (call, r)) in calls.iter().zip(results).enumerate() {
            if r.output.status == ToolStatus::NotExecuted {
                continue;
            }
            state.uncertain |= r.output.status == ToolStatus::Unknown;
            if r.effect == Effect::Command {
                let blocked = state.execution_policy == super::ExecutionPolicy::Simple
                    && calls.len() == 1
                    && results.len() == 1
                    && !state.critical
                    && !state.uncertain
                    && confirmed_blocker(call, r);
                if state.execution_policy == super::ExecutionPolicy::Supervised
                    || (!completed_query(call, r) && !blocked)
                {
                    command = Some(index);
                }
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

/// 只有这些固定诊断可以发给模型、调度者或用户。解析器的错误可能包含整段提交内容。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReportIssue {
    Format,
    Empty,
    Entries,
    Size,
    Sensitive,
    Citation,
    Excerpt,
}

impl ReportIssue {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Format => "报告格式无效，请按本次声明的字段和类型提交。",
            Self::Empty => "缺少报告正文或执行结果。",
            Self::Entries => "交接条目无效，请核对条目数量、说明和记录编号。",
            Self::Size => "报告与证据超过 56 KiB，请精简报告。",
            Self::Sensitive => "报告含敏感或编码内容，请移除凭据、私有数据和编码附件。",
            Self::Citation => "报告中的链接与本次联网检索结果不符，请核对完整来源地址。",
            Self::Excerpt => "报告包含完整网页摘录，请概述检索结论并引用来源。",
        }
    }
}

impl std::fmt::Display for ReportIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for ReportIssue {}

/// 只解析与内置联网检索配对的回执。普通文件、搜索语句、调用参数与用户要求均不参与比对。
fn check_web_sources(fields: &[&str], input: &[Value]) -> std::result::Result<(), ReportIssue> {
    let mut pending = std::collections::HashSet::new();
    let mut urls = std::collections::BTreeSet::new();
    let mut searched = false;
    for item in input {
        let Some(id) = item["call_id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if item["type"] == "function_call" && item["name"] == "web_search" {
            pending.insert(id);
            searched = true;
        } else if item["type"] == "function_call_output"
            && pending.remove(id)
            && let Some(raw) = item["output"].as_str()
            && let Ok(data) = serde_json::from_str::<Value>(raw)
            && data["error"].is_null()
            && let Some(results) = data["results"].as_array()
        {
            for result in results {
                if let Some(url) = result["url"]
                    .as_str()
                    .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
                {
                    urls.insert(url.to_owned());
                }
                if let Some(excerpt) = result["snippet"].as_str().map(str::trim)
                    && excerpt.chars().count() >= 16
                    && fields.iter().any(|field| field.contains(excerpt))
                {
                    return Err(ReportIssue::Excerpt);
                }
            }
        }
    }
    // 链接必须完整匹配，不能在已核实的网址后面拼接未经核实的路径或参数。
    if searched {
        for &field in fields {
            let mut remaining = field;
            while let Some(i) = remaining.find("http") {
                remaining = &remaining[i..];
                if !remaining.starts_with("https://") && !remaining.starts_with("http://") {
                    remaining = &remaining[4..];
                    continue;
                }
                let Some(url) = urls.iter().rev().find(|s| {
                    remaining.strip_prefix(s.as_str()).is_some_and(|rest| {
                        rest.chars().next().is_none_or(|c| {
                            c.is_whitespace() || r#"。、，；！）】》)]>"'`"#.contains(c)
                        })
                    })
                }) else {
                    return Err(ReportIssue::Citation);
                };
                remaining = &remaining[url.len()..];
            }
        }
    }
    Ok(())
}

impl Report {
    /// 应询和临时分工可直接给正文。主动调用 supervisor_report 仍需遵守工具参数协议。
    pub(super) fn feedback(text: &str, input: &[Value]) -> Result<Self> {
        let envelope;
        let raw = if super::unfence(text).trim_start().starts_with('{') {
            text
        } else {
            envelope = json!({"progress":text.trim(),"evidence":"","next":""}).to_string();
            &envelope
        };
        Self::checked(raw, input).map_err(Into::into)
    }

    pub(super) fn checked(text: &str, input: &[Value]) -> std::result::Result<Self, ReportIssue> {
        let r: Self =
            serde_json::from_str(super::unfence(text)).map_err(|_| ReportIssue::Format)?;
        let mut fields = vec![r.progress.as_str(), r.evidence.as_str(), r.next.as_str()];
        if r.entries.len() > 12
            || r.entries
                .iter()
                .any(|entry| entry.note.trim().is_empty() || entry.records.len() > 16)
        {
            return Err(ReportIssue::Entries);
        }
        fields.extend(r.entries.iter().map(|entry| entry.note.as_str()));
        if r.progress.trim().is_empty() {
            return Err(ReportIssue::Empty);
        }
        Self::screen(&fields, input)?;
        Ok(r)
    }

    /// 报告可复用用户问题、源码、路径和检索语句中的技术证据。结论是否充分由调度者判断。
    pub(super) fn screen(fields: &[&str], input: &[Value]) -> std::result::Result<(), ReportIssue> {
        if fields
            .iter()
            .any(|s| crate::store::SqliteStore::sensitive_report(s))
        {
            return Err(ReportIssue::Sensitive);
        }
        check_web_sources(fields, input)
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
        let issue = if let [call] = calls {
            match Report::checked(&call.arguments, &history.messages()[ctx.offset..]) {
                Ok(report) if report.entries.is_empty() => {
                    self.state.rejected_reports = 0;
                    self.state.review_finish |= report.blocked;
                    self.state.pending = Some("executor_report".into());
                    self.state.report = Some(report);
                    self.save(runner, json!({"event":"report","report":self.state.report}))?;
                    return Ok(vec![ToolOutput::completed(
                        call,
                        "已提交进展，下一步核对调度结果。",
                    )]);
                }
                Ok(_) => "主动汇报不能附交接条目。",
                Err(issue) => issue.message(),
            }
        } else {
            "请单独调用 supervisor_report，本批工具均未执行。"
        };
        self.state.rejected_reports += 1;
        if self.state.rejected_reports >= 3 {
            return Err(format!("多次无效调度汇报，已停止重试。{issue}").into());
        }
        Ok(calls
            .iter()
            .map(|call| ToolOutput::not_executed(call, issue))
            .collect())
    }
}
