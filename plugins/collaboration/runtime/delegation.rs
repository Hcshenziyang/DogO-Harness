//! 需要并行或写回的委派才创建隔离任务图。只读咨询复用宿主执行路径。
use super::Flow;
use dogo_agent::{EventSink, ToolCall, ToolOutput, ToolStatus};
use dogo_harness::{
    runtime::turn::{Progress, StepProgress, StepResult, TurnContext},
    tools::{self, ToolSnapshot},
};

impl Flow<'_> {
    pub(crate) async fn execute_delegations(
        &self,
        context: &mut TurnContext<'_>,
        failures: &mut StepProgress,
        snapshot: &ToolSnapshot,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        if calls.iter().any(|c| c.name != tools::DELEGATE_TASK) {
            let reason = "请将隔离委派作为单独一批发出，其他工具按先后分开发送，本批未执行。";
            failures.observe(&calls[0], reason, Progress::Failed)?;
            return Ok(calls
                .iter()
                .map(|c| ToolOutput::not_executed(c, reason))
                .collect());
        }
        if context.tools.superseded() {
            return Ok(calls
                .iter()
                .map(|c| ToolOutput::not_executed(c, tools::SUPERSEDED))
                .collect());
        }
        let replies = self
            .parallel_delegates(context, snapshot, calls, events)
            .await?;
        for (call, output) in calls.iter().zip(&replies) {
            let progress = if output.status == ToolStatus::Completed {
                Progress::Advanced
            } else {
                Progress::Failed
            };
            failures.observe(call, &output.output, progress)?;
        }
        Ok(replies)
    }
}
