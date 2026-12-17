//! 编排层只区分委派与普通工具。普通工具的具体名称、参数、权限和审计均由工具层管理。
use super::{
    StepProgress, StepResult, ToolCall, ToolOutput, ToolSnapshot, TurnContext, TurnRunner,
    progress::Progress,
};
use crate::steps::StepLog;
use crate::tools;
use serde_json::json;

impl<'a> From<&'a ToolCall> for tools::ToolRequest<'a> {
    fn from(call: &'a ToolCall) -> Self {
        Self {
            call_id: &call.call_id,
            name: &call.name,
            arguments: &call.arguments,
        }
    }
}

fn output(request: &tools::ToolRequest<'_>, text: String) -> ToolOutput {
    ToolOutput {
        call_id: request.call_id.to_owned(),
        output: text,
    }
}

impl TurnRunner<'_> {
    pub(super) async fn execute_tools(
        &self,
        context: &mut TurnContext<'_>,
        failures: &mut StepProgress,
        snapshot: &ToolSnapshot,
        calls: &[ToolCall],
    ) -> StepResult<Vec<ToolOutput>> {
        let requests = calls
            .iter()
            .map(tools::ToolRequest::from)
            .collect::<Vec<_>>();
        let mut outputs = Vec::with_capacity(calls.len());
        let delegates = requests
            .iter()
            .filter(|r| r.name == tools::DELEGATE_TASK)
            .count();
        let isolate = delegates > 1
            || (delegates == 1
                && context.conversation_id.is_some()
                && (snapshot.can_write() || snapshot.allow_temporary));
        if isolate && requests.iter().any(|r| r.name != tools::DELEGATE_TASK) {
            let error = json!({"error":"请将并行委派作为单独一批发出，其他工具按先后分开发送，本批未执行。"}).to_string();
            return Ok(calls
                .iter()
                .map(|call| ToolOutput::new(call, &error))
                .collect());
        }
        // 连续委派共用一个并行组，其他工具仍按原顺序和权限分批。
        for group in requests
            .chunk_by(|a, b| (a.name == tools::DELEGATE_TASK) == (b.name == tools::DELEGATE_TASK))
        {
            if group[0].name == tools::DELEGATE_TASK && context.tools.superseded.is_cancelled() {
                let skipped = tools::ToolResult::superseded_text();
                outputs.extend(group.iter().map(|request| output(request, skipped.clone())));
                continue;
            }
            if group.len() > 1
                && context.conversation_id.is_none()
                && group[0].name == tools::DELEGATE_TASK
            {
                for req in group {
                    outputs.push(output(
                        req,
                        json!({"error":"下一级只读顾问每次只允许一项委派"}).to_string(),
                    ));
                }
            } else if isolate && group[0].name == tools::DELEGATE_TASK {
                let replies = self.parallel_delegates(context, snapshot, group).await?;
                if group.len() != replies.len() {
                    return Err("委派结果数量与请求不匹配".into());
                }
                for (request, result) in group.iter().zip(replies) {
                    outputs.push(output(request, result));
                }
            } else if let [request] = group
                && request.name == tools::DELEGATE_TASK
            {
                let (result, progress) = self.single_delegation(context, snapshot, request).await?;
                failures.observe(request, &result, progress)?;
                outputs.push(output(request, result));
            } else {
                let results = context
                    .tools
                    .call_batch(self.run_id, group, snapshot)
                    .await?;
                if group.len() != results.len() {
                    return Err("工具结果数量与请求不匹配".into());
                }
                for (call, result) in group.iter().zip(results) {
                    if result.not_executed() {
                        outputs.push(output(call, result.text));
                        continue;
                    }
                    let (result, progress) = context.tool_feedback(call, result)?;
                    failures.observe(call, &result, progress)?;
                    outputs.push(output(call, result));
                }
            }
        }
        Ok(outputs)
    }

    async fn single_delegation(
        &self,
        context: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        request: &tools::ToolRequest<'_>,
    ) -> StepResult<(String, Progress)> {
        let detail = serde_json::from_str::<serde_json::Value>(request.arguments)
            .ok()
            .and_then(|args| args["agent_id"].as_i64())
            .map(|id| format!("目标助手 {id}"));
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Tool,
            request.name,
            Some(request.call_id),
            detail.as_deref(),
        )?;

        let (result, progress, status) = match self.delegate(context, snapshot, request).await {
            Ok(text) => (text, Progress::Advanced, "completed"),
            Err(error) => (
                json!({"error":error}).to_string(),
                Progress::Failed,
                "failed",
            ),
        };
        self.store.finish_tool(step, status, None, &result)?;

        Ok((result, progress))
    }
}

impl TurnContext<'_> {
    fn tool_feedback(
        &self,
        call: &tools::ToolRequest<'_>,
        result: tools::ToolResult,
    ) -> StepResult<(String, Progress)> {
        let failed = result.failed();
        let effect = result.effect;
        let mut result = result.text;
        if self.review && effect == tools::Effect::Command && failed {
            return Err("候选副本验证命令未通过，已停止写回".into());
        }
        let mut progress = if failed {
            Progress::Failed
        } else if effect.is_read() {
            Progress::Read
        } else {
            Progress::Advanced
        };
        if !failed
            && self.independent_review()
            && effect == tools::Effect::ReadFile
            && let Ok(args) = serde_json::from_str::<serde_json::Value>(call.arguments)
            && let Some(path) = args["path"].as_str()
            && let Some(index) = self.review_files.iter().position(|name| name == path)
            && tokio::task::block_in_place(|| {
                self.tools
                    .delivery_text(path)
                    .is_ok_and(|text| text == result)
            })
        {
            result = crate::agent_loop::evidence::numbered(index + 1, &result);
        }
        if let Some(delivery) = &self.delivery
            && effect == tools::Effect::WriteFile
            && !failed
            && serde_json::from_str::<serde_json::Value>(call.arguments)
                .is_ok_and(|args| args["path"] == delivery.rule.path)
        {
            let (message, passed) =
                tokio::task::block_in_place(|| delivery.feedback(&self.tools, result));
            result = message;
            if !passed {
                progress = Progress::Rework;
            }
        }

        Ok((result, progress))
    }
}
