//! 编排层只区分委派与普通工具。普通工具的具体名称、参数、权限和审计均由工具层管理。
use super::{
    StepProgress, StepResult, ToolCall, ToolOutput, ToolSnapshot, TurnContext, TurnRunner,
    progress::Progress,
};
use crate::tools;
use dogo_agent::{EventSink, ToolStatus};

impl TurnRunner<'_> {
    /// 只执行助手已配置的验证命令。强制使用候选副本，复用普通命令审批和审计。
    pub async fn verify_command(
        &self,
        context: &mut TurnContext<'_>,
        id: i64,
        batch: &crate::workspace::WorkspaceBatch,
    ) -> StepResult<tools::ToolResult> {
        let command = context.preferences.verification.trim();
        if command.is_empty() {
            return Err("尚未配置验证命令".into());
        }
        let root = tokio::task::block_in_place(|| batch.checkout(0, &self.cancel))?;
        let saved = context
            .tools
            .workspace
            .replace(crate::workspace::Workspace {
                id,
                root: batch.root().into(),
            });
        context.tools.isolate(Some(root));
        let result = self.execute_verification(context, command).await;
        context.tools.isolate(None);
        context.tools.workspace = saved;
        result
    }

    /// 已绑定隔离目录后，显式验收与助手配置的预提交检查复用同一审批、沙箱和审计。
    pub(crate) async fn execute_verification(
        &self,
        context: &TurnContext<'_>,
        command: &str,
    ) -> StepResult<tools::ToolResult> {
        use crate::events::{HarnessEvents, RunActor};
        let snapshot = context.tools.snapshot(tools::ToolScope::Standard).await?;
        let request = ToolCall {
            call_id: "pre-merge".into(),
            name: tools::RUN_COMMAND.into(),
            arguments: serde_json::json!({"command":command}).to_string(),
            status: None,
        };
        let events = HarnessEvents {
            partial: None,
            observer: self.observer(),
            actor: Some(RunActor::new(context.agent_id, false, None)),
        };
        let results = context
            .tools
            .call_batch(self.run_id, &[request], &snapshot, &events)
            .await?;
        let [report]: [_; 1] = results
            .try_into()
            .map_err(|_| "未收到唯一的验证命令结果，停止写回")?;
        Ok(report)
    }

    pub(super) async fn execute_batch(
        &self,
        context: &mut TurnContext<'_>,
        failures: &mut StepProgress,
        snapshot: &ToolSnapshot,
        group: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        let mut outputs = Vec::with_capacity(group.len());
        let results = context
            .tools
            .call_batch(self.run_id, group, snapshot, events)
            .await?;
        if group.len() != results.len() {
            return Err("工具结果数量与请求不匹配".into());
        }
        for (call, result) in group.iter().zip(results) {
            if result.output.status == ToolStatus::NotExecuted
                && context.tools.superseded.is_cancelled()
            {
                outputs.push(result.output);
                continue;
            }
            let (output, progress) = context.tool_feedback(call, result)?;
            failures.observe(call, &output.output, progress)?;
            outputs.push(output);
        }
        Ok(outputs)
    }
}

impl TurnContext<'_> {
    fn tool_feedback(
        &self,
        call: &ToolCall,
        result: tools::ToolResult,
    ) -> StepResult<(ToolOutput, Progress)> {
        let tools::ToolResult { output, effect } = result;
        if output.status != ToolStatus::Completed {
            if self.review_files.is_some() && effect == tools::Effect::Command {
                return Err("候选副本验证命令未通过，已停止写回".into());
            }
            return Ok((output, Progress::Failed));
        }
        let progress = if effect.is_read() {
            Progress::Read
        } else {
            Progress::Advanced
        };
        if let Some(guard) = &self.guard {
            return guard.feedback(self, call, effect, output, progress);
        }
        Ok((output, progress))
    }
}
