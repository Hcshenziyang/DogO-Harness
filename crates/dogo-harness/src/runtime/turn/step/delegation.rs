//! 固定助手的只读咨询。父回合等待子回合完成，按调用顺序记录工具结果。
use super::{Progress, Session, StepResult, TurnContext, TurnRunner};
use crate::{
    agent::Stage,
    runtime::turn::{ChildSpace, ChildTask, StepLog},
    tools::{self, ToolSnapshot},
};
use dogo_agent::{Event, EventSink, ToolCall, ToolError, ToolOutput, ToolStatus};
use serde_json::{Value, json};

impl Session<'_, '_, '_> {
    /// 普通工具可与一次咨询混发。多项委派需要编排策略，不能执行半批后再拒绝。
    pub(super) async fn execute_calls(
        &mut self,
        snapshot: &ToolSnapshot,
        calls: &[ToolCall],
        events: &dyn EventSink,
    ) -> StepResult<Vec<ToolOutput>> {
        let context = &mut *self.context;
        let failures = &mut self.progress;
        let mut delegates = calls
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name == tools::DELEGATE_TASK);
        let Some((index, call)) = delegates.next() else {
            return self
                .runner
                .execute_batch(context, failures, snapshot, calls, events)
                .await;
        };
        if context.tools.permission_mode() == Some(tools::PermissionMode::ReadOnly) {
            let reason = "已切换为只读，本批包含委派，未执行。";
            failures.observe(call, reason, Progress::Failed)?;
            return Ok(calls
                .iter()
                .map(|c| ToolOutput::not_executed(c, reason))
                .collect());
        }
        if let Some(controls) = &self.controls
            && let Some(group) =
                controls.delegate_group(self.runner, context, failures, snapshot, calls, events)
        {
            return group.await;
        }
        if delegates.next().is_some() {
            let reason = "每批只允许一次只读委派，请等待结果后再委派。本批未执行。";
            failures.observe(call, reason, Progress::Failed)?;
            return Ok(calls
                .iter()
                .map(|c| ToolOutput::not_executed(c, reason))
                .collect());
        }
        let mut outputs = Vec::with_capacity(calls.len());
        if index > 0 {
            outputs.extend(
                self.runner
                    .execute_batch(context, failures, snapshot, &calls[..index], events)
                    .await?,
            );
        }
        if context.tools.superseded() {
            outputs.push(ToolOutput::not_executed(call, tools::SUPERSEDED));
        } else {
            events.emit(Event::ToolStarted(call));
            let output = self
                .runner
                .single_delegation(context, snapshot, call)
                .await?;
            events.emit(Event::ToolFinished(&output));
            let progress = if output.status == ToolStatus::Completed {
                Progress::Advanced
            } else {
                Progress::Failed
            };
            failures.observe(call, &output.output, progress)?;
            outputs.push(output);
        }
        if index + 1 < calls.len() {
            outputs.extend(
                self.runner
                    .execute_batch(context, failures, snapshot, &calls[index + 1..], events)
                    .await?,
            );
        }
        Ok(outputs)
    }
}

impl TurnRunner<'_> {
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

    async fn delegate(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        request: &ToolCall,
    ) -> Result<String, ToolError> {
        let task = snapshot
            .delegation(&request.arguments)
            .map_err(ToolError::not_executed)?;
        if task.mode != tools::DelegationMode::Sync {
            use crate::runtime::delivery::{Action, Delegated, Delivery, Destination, Target};
            let chat = parent
                .conversation_id
                .ok_or_else(|| ToolError::not_executed("仅主会话可异步委派"))?;
            if !parent.ancestors.is_empty()
                || parent.max_depth == 0
                || self.cancel.is_cancelled()
                || self
                    .store
                    .delivery_origin(self.run_id)
                    .map_err(|e| ToolError::Fatal(e.into()))?
                    .is_some()
            {
                return Err(ToolError::not_executed(
                    "自动任务、子任务或已取消任务不可再次异步分派",
                ));
            }
            let child = self.fixed_agent(parent, snapshot, task.agent_id)?;
            let project = parent.project.map(|p| p.id);
            let port = self.service.delegated_sessions(project);
            let receipt = port
                .submit(
                    Delivery {
                        key: format!("{}:{}", self.run_id, request.call_id),
                        destination: Destination {
                            target: Target::New {
                                agent_id: child.id,
                                title: format!(
                                    "异步咨询 · {}",
                                    task.task.chars().take(36).collect::<String>()
                                ),
                            },
                            action: Action::Run,
                            model_readable: false,
                        },
                        text: task.task,
                        on_finish: Some(Destination {
                            target: Target::Existing {
                                conversation_id: chat,
                                agent_id: Some(parent.agent_id),
                            },
                            action: if task.mode == tools::DelegationMode::AsyncRun {
                                Action::Run
                            } else {
                                Action::Notify
                            },
                            model_readable: false,
                        }),
                        supersede_key: None,
                        expires_at: None,
                    },
                    Some(Delegated {
                        parent: parent.agent_id,
                        chat,
                        workspace: self.workspace_id(),
                        read: snapshot.source().is_some()
                            && self
                                .store
                                .tool_policy(child.id)
                                .map_err(|e| ToolError::Fatal(e.into()))?
                                .read_file,
                        model: child.settings.model.clone(),
                    }),
                    None,
                )
                .map_err(|e| ToolError::not_executed(e.to_string()))?;
            return Ok(json!({"status":"accepted","conversation_id":receipt.conversation_id,"run_id":receipt.run_id,"delivery_id":receipt.delivery_id}).to_string());
        }
        let mut stage = Stage::fixed(task.agent_id, task.task);
        stage.read_only = true;
        let worker = self.fixed_agent(parent, snapshot, task.agent_id)?;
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
