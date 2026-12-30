//! 普通工具的具体名称、参数、权限和审计均由工具层管理。
use super::{StepProgress, StepResult, ToolCall, ToolSnapshot, TurnContext, TurnRunner};
use crate::tools;
use dogo_agent::EventSink;

impl TurnRunner<'_> {
    pub(super) async fn execute_batch(
        &self,
        context: &TurnContext<'_>,
        progress: &mut StepProgress,
        snapshot: &ToolSnapshot,
        group: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<tools::ToolResult>> {
        let results = context
            .tools
            .call_batch(self.run_id, group, snapshot, events)
            .await?;
        if group.len() != results.len() {
            return Err("工具结果数量与请求不匹配".into());
        }
        if !context.tools.superseded.is_cancelled() {
            progress.observe(group, &results);
        }
        Ok(results)
    }
}
