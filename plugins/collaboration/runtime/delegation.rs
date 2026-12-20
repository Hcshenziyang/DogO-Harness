//! 连续委派共用一个隔离批次。真实工具执行和每个子回合仍交给宿主。
use super::Flow;
use dogo_agent::{Event, EventSink, ToolCall, ToolOutput, ToolStatus};
use dogo_harness::{
    runtime::turn::{Progress, StepLog, StepProgress, StepResult, TurnContext},
    tools::{self, ToolSnapshot},
};
use serde_json::Value;

impl Flow<'_> {
    pub(crate) async fn execute_delegations(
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
                && (snapshot.can_write() || snapshot.allows_temporary()));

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
                if context.tools.superseded() {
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

            outputs.extend(
                self.execute_batch(context, failures, snapshot, group, events)
                    .await?,
            );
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
            dogo_storage::StepKind::Tool,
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

use dogo_agent::ToolError;
use dogo_harness::{
    agent::Stage,
    runtime::turn::{ChildSpace, ChildTask},
};
use serde_json::json;

impl Flow<'_> {
    pub(crate) async fn delegate(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        request: &ToolCall,
    ) -> Result<String, ToolError> {
        let task = snapshot
            .delegation(&request.arguments)
            .map_err(ToolError::not_executed)?;
        let mut stage = Stage::fixed(task.agent_id, task.task);
        // 没有交付能力时，共享空间中的单次委派也只能做只读咨询。
        if !self.delivery {
            stage.read_only = true;
        }
        let worker = self.worker(parent, snapshot, &stage)?;
        let child = self
            .run_child(
                parent,
                snapshot,
                ChildTask {
                    call_id: &request.call_id,
                    agent: &worker,
                    stage: &stage,
                    task: &stage.task,
                    space: ChildSpace::Shared,
                },
            )
            .await?;
        Ok(
            json!({"conversation_id":child.id,"agent_id":task.agent_id,"result":child.answer})
                .to_string(),
        )
    }
}
