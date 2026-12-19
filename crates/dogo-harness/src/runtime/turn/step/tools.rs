//! 编排层只区分委派与普通工具。普通工具的具体名称、参数、权限和审计均由工具层管理。
use super::{
    StepProgress, StepResult, ToolCall, ToolOutput, ToolSnapshot, TurnContext, TurnRunner,
    progress::Progress,
};
use crate::{events::step_log::StepLog, tools};
use dogo_agent::{Event, EventSink, ToolStatus};
use serde_json::Value;

impl TurnRunner<'_> {
    pub(super) async fn execute_tools(
        &self,
        context: &mut TurnContext<'_>,
        failures: &mut StepProgress,
        snapshot: &ToolSnapshot,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        let delegates = calls
            .iter()
            .filter(|r| r.name == tools::DELEGATE_TASK)
            .count();
        let isolate = delegates > 1
            || (delegates == 1
                && context.conversation_id.is_some()
                && (snapshot.can_write() || snapshot.allow_temporary));

        if isolate && delegates != calls.len() {
            let reason = "请将并行委派作为单独一批发出，其他工具按先后分开发送，本批未执行。";
            failures.observe(&calls[0], reason, Progress::Failed)?;
            return Ok(calls
                .iter()
                .map(|call| ToolOutput::not_executed(call, reason))
                .collect());
        }
        let mut outputs = Vec::with_capacity(calls.len());
        // 连续委派共用一个并行组，普通工具仍按原顺序和授权分批。
        for group in calls
            .chunk_by(|a, b| (a.name == tools::DELEGATE_TASK) == (b.name == tools::DELEGATE_TASK))
        {
            if group[0].name == tools::DELEGATE_TASK {
                if context.tools.superseded.is_cancelled() {
                    outputs.extend(
                        group
                            .iter()
                            .map(|call| ToolOutput::not_executed(call, tools::SUPERSEDED)),
                    );
                    continue;
                }
                let replies = if group.len() > 1 && context.conversation_id.is_none() {
                    group
                        .iter()
                        .map(|call| {
                            ToolOutput::not_executed(call, "下一级只读顾问每次只允许一项委派")
                        })
                        .collect()
                } else if isolate {
                    self.parallel_delegates(context, snapshot, group, events)
                        .await?
                } else {
                    let call = &group[0];
                    events.emit(Event::ToolStarted(call));
                    let output = self.single_delegation(context, snapshot, call).await?;
                    events.emit(Event::ToolFinished(&output));
                    vec![output]
                };
                for (call, output) in group.iter().zip(replies) {
                    let progress = if output.status == ToolStatus::Completed {
                        Progress::Advanced
                    } else {
                        Progress::Failed
                    };
                    failures.observe(call, &output.output, progress)?;
                    outputs.push(output);
                }
                continue;
            }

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
        }
        Ok(outputs)
    }

    async fn single_delegation(
        &self,
        context: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        request: &ToolCall,
    ) -> StepResult<ToolOutput> {
        let detail = serde_json::from_str::<Value>(&request.arguments)
            .ok()
            .and_then(|args| args["agent_id"].as_i64())
            .map(|id| format!("目标助手 {id}"));
        let step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Tool,
            &request.name,
            Some(&request.call_id),
            detail.as_deref(),
        )?;
        let output = ToolOutput::resolve(request, self.delegate(context, snapshot, request).await)?;
        self.store
            .finish_tool(step, output.status.as_str(), None, &output.model_output())?;
        Ok(output)
    }
}

impl TurnContext<'_> {
    fn tool_feedback(
        &self,
        call: &ToolCall,
        result: tools::ToolResult,
    ) -> StepResult<(ToolOutput, Progress)> {
        let tools::ToolResult { mut output, effect } = result;
        if output.status != ToolStatus::Completed {
            if self.review && effect == tools::Effect::Command {
                return Err("候选副本验证命令未通过，已停止写回".into());
            }
            return Ok((output, Progress::Failed));
        }
        let mut progress = if effect.is_read() {
            Progress::Read
        } else {
            Progress::Advanced
        };
        if let Some(delivery) = &self.delivery
            && effect == tools::Effect::WriteFile
            && serde_json::from_str::<Value>(&call.arguments)
                .is_ok_and(|args| args["path"] == delivery.rule.path)
        {
            let (message, passed) =
                tokio::task::block_in_place(|| delivery.feedback(&self.tools, output.output));
            output.output = message;
            if !passed {
                progress = Progress::Rework;
            }
        }
        Ok((output, progress))
    }
}
