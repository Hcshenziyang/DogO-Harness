//! 所有普通工具走相同的调用顺序。先按本步路由和实时授权准备，再执行策略、审批和记账。
//! 一次调用对应一个步骤，成功与否和返回内容分开处理，结果按原 call_id 顺序交还。
use super::{
    SUPERSEDED, ToolSnapshot, TurnTools,
    approval::Approval,
    arguments::{Arguments, argument_digest, display_arguments},
    outcome::{Effect, Output, ToolResult, fatal},
    parse,
    router::{Binding, Call},
};
use crate::{
    config::{Action, ToolDecision},
    events::step_log::current_worker,
    store::{StepKind, StepStart},
};
use dogo_agent::{Event, EventSink, ToolCall, ToolError};
use futures_util::future::try_join_all;
use serde_json::{Value, json};
use std::collections::HashSet;

struct Prepared<'a> {
    binding: &'a Binding,
    arguments: Value,
    digest: Option<[u8; 32]>,
    decision: ToolDecision<'a>,
}

impl Prepared<'_> {
    /// 分组只用本步快照，实时授权与重试检查推迟到本组真正开始时。
    async fn authorize(
        mut self,
        tools: &TurnTools,
        run: i64,
        snapshot: &ToolSnapshot,
    ) -> Result<Self, ToolError> {
        self.binding.authorize(tools, snapshot).await?;
        // 工具可能在其他操作之后才开始，审批模式必须在此时取，而非批次分组时。
        if self.decision.action == Action::Allow
            && let Some(rule) = self.binding.confirmation(
                tools.permissions.for_snapshot(snapshot.mode),
                &self.arguments,
            )
        {
            self.decision = ToolDecision {
                action: Action::Ask,
                rule,
            };
        }
        if self.decision.action == Action::Allow
            && self
                .binding
                .needs_retry_approval(tools, run, self.digest.as_ref())?
        {
            self.decision = ToolDecision {
                action: Action::Ask,
                rule: "相同参数的上次执行结果未知，请先核实再重试",
            };
        }
        Ok(self)
    }

    fn kind(&self) -> StepKind {
        match self.decision.action {
            Action::Ask => StepKind::Approval,
            Action::Allow
                if self.binding.effect().command_approval()
                    || matches!(self.binding, Binding::Window(_)) =>
            {
                StepKind::Approval
            }
            _ => StepKind::Tool,
        }
    }

    /// 记录路径或命令摘要。策略审计只保留来源和规则，绝不把整份审批参数写入详情。
    fn detail(&self, root: Option<&str>) -> Option<String> {
        let args = &self.arguments;
        let mut detail = match self.binding.effect() {
            _ if self.decision.action == Action::Deny => json!({}),
            _ if matches!(self.binding, Binding::Window("computer_click")) => {
                json!({"control":args["control"]})
            }
            _ if matches!(self.binding, Binding::Window(_)) => json!({}),
            Effect::Command | Effect::StartService => {
                json!({"command":args["command"].as_str(), "cwd":root})
            }
            Effect::ReadFile | Effect::WriteFile | Effect::Relocate => {
                json!({"path":args["path"].as_str(), "root":root})
            }
            Effect::WebSearch => json!({
                "query_chars":args["query"].as_str().map(|s|s.chars().count()),
                "limit":args["limit"].as_u64().unwrap_or(5).min(5)
            }),
            Effect::Search => json!({"root":root,"path":args["path"].as_str().unwrap_or(".")}),
            Effect::ReadImage => json!({"image":args["image"].as_u64()}),
            Effect::ReadDocument if matches!(self.binding, Binding::Builtin(tool) if tool.name == "git_query") =>
            {
                let operation = args["operation"].as_str().filter(|op| {
                    matches!(
                        *op,
                        "status" | "history" | "base" | "diff" | "staged" | "unstaged"
                    )
                });
                json!({"operation":operation, "root":root})
            }
            Effect::ReadDocument => json!({"name":args["name"].as_str()}),
            Effect::StopService | Effect::Other => json!({}),
        };
        if self.decision.rule != "default" || self.decision.action != Action::Allow {
            detail["policy"] = json!({"rule":self.decision.rule, "action":self.decision.action, "source":self.binding.source()});
        } else if let Some(name) = detail["name"].as_str() {
            return Some(name.to_owned());
        }
        (detail != json!({})).then(|| detail.to_string())
    }
}

impl TurnTools {
    pub(crate) async fn call_batch(
        &self,
        run_id: i64,
        requests: &[ToolCall],
        snapshot: &ToolSnapshot,
        events: &dyn EventSink,
    ) -> dogo_agent::Result<Vec<ToolResult>> {
        let mut results = Vec::with_capacity(requests.len());
        let mut pending = Vec::new();
        let mut writes = HashSet::new();
        for request in requests {
            let prepared = self.prepare(request, snapshot);
            if self.isolation.is_none()
                && !matches!(&prepared, Ok(p) if matches!(p.binding, Binding::Window(_)))
                && let Some(gate) = &self.approvals
            {
                gate.window.access.release();
            }
            let parallel = prepared.as_ref().is_ok_and(|p| p.binding.parallel());
            let write = prepared
                .as_ref()
                .ok()
                .and_then(|p| p.digest)
                .map(|digest| (&request.name, digest));
            // 独占工具和重复写入都要等前一组落库。不同参数仍遵循服务自己的并发设置。
            if !parallel || write.is_some_and(|key| writes.contains(&key)) {
                results.extend(try_join_all(pending.drain(..)).await?);
                writes.clear();
            }
            let job = self.invoke(run_id, request, snapshot, prepared, events);
            if parallel {
                writes.extend(write);
                pending.push(job);
            } else {
                results.push(job.await?);
            }
        }
        // 可反馈给模型的失败已是正常结果。宿主错误须中止本组并释放等待中的审批。
        results.extend(try_join_all(pending).await?);
        Ok(results)
    }

    fn prepare<'a>(
        &'a self,
        request: &ToolCall,
        snapshot: &'a ToolSnapshot,
    ) -> Result<Prepared<'a>, ToolError> {
        let binding = snapshot.router.get(&request.name).ok_or_else(|| {
            ToolError::not_executed(format!(
                "本次请求没有可用的已授权工具 {}，调用未发出",
                request.name
            ))
        })?;
        let Arguments(mut arguments) =
            parse(&request.arguments).map_err(ToolError::not_executed)?;
        let digest = binding
            .may_write_remote()
            .then(|| argument_digest(&mut arguments));
        let decision = self.policy.decide(
            binding.source(),
            &request.name,
            self.agent_id,
            self.workspace.as_ref().map(|space| space.id),
            &arguments,
        );
        Ok(Prepared {
            binding,
            arguments,
            digest,
            decision,
        })
    }

    async fn invoke(
        &self,
        run_id: i64,
        request: &ToolCall,
        snapshot: &ToolSnapshot,
        prepared: Result<Prepared<'_>, ToolError>,
        events: &dyn EventSink,
    ) -> dogo_agent::Result<ToolResult> {
        events.emit(Event::ToolStarted(request));
        let prepared = match prepared {
            Ok(call) => call.authorize(self, run_id, snapshot).await,
            Err(error) => Err(error),
        };
        if let Err(ToolError::Fatal(error)) = prepared {
            return Err(error);
        }
        // 驱动只读调用也参与重复读取检测。
        let driver_read = prepared.as_ref().is_ok_and(|call| {
            matches!(call.binding, Binding::Window("computer_call"))
                && super::computer_history::is_read(&call.arguments)
        });
        let (kind, effect, detail) = match &prepared {
            Ok(call) => (
                call.kind(),
                call.binding.effect(),
                call.detail(call.binding.directory(self)),
            ),
            Err(_) => (StepKind::Tool, Effect::Other, None),
        };
        let detail = if effect == Effect::Command
            && let Some(target) = &snapshot.command_target
        {
            let mut data: Value = detail
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            data["discussion_agent_id"] = json!(target.agent);
            data["workspace_id"] = json!(target.workspace);
            data["cwd"] = json!(target.workspace);
            data["disposable"] = json!(true);
            Some(data.to_string())
        } else if self.isolation.is_some() && effect == Effect::WriteFile {
            let mut data: Value = detail
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            data["staged"] = json!(true);
            Some(data.to_string())
        } else {
            detail
        };
        let digest = prepared.as_ref().ok().and_then(|p| p.digest.as_ref());
        let step = self.store.record_step(StepStart {
            run: run_id,
            agent: self.agent_id,
            kind,
            name: &request.name,
            call_id: Some(&request.call_id),
            detail: detail.as_deref(),
            worker: current_worker(),
            argument_digest: digest.map(|bytes| bytes.as_slice()),
        })?;
        let result = match prepared {
            Ok(prepared) => {
                let call = Call {
                    tools: self,
                    snapshot,
                    run_id,
                    step,
                    request,
                    events,
                    arguments: &prepared.arguments,
                    digest: prepared.digest.as_ref(),
                    approval_rule: (prepared.decision.action == Action::Ask)
                        .then_some(prepared.decision.rule),
                };
                self.execute_checked(prepared.binding, prepared.decision, call)
                    .await
            }
            Err(error) => Err(error),
        };
        let (mut outcome, audit) = ToolResult::recorded(request, effect, result)?;
        if driver_read {
            outcome.effect = Effect::ReadDocument;
        }
        let output = &outcome.output;
        events.emit(Event::ToolFinished(output));
        self.store.finish_tool(
            step,
            output.status.as_str(),
            audit.as_deref(),
            &output.model_output(),
        )?;
        Ok(outcome)
    }

    async fn execute_checked(
        &self,
        binding: &Binding,
        decision: ToolDecision<'_>,
        call: Call<'_>,
    ) -> Result<Output, ToolError> {
        if self.superseded.is_cancelled() {
            return Err(ToolError::not_executed(SUPERSEDED));
        }
        if decision.action == Action::Deny {
            return Err(ToolError::not_executed(format!(
                "工具策略 {} 拒绝调用 {}，未执行。请勿重试。",
                decision.rule, call.request.name,
            )));
        }
        // 命令需要显示真实执行目标和隔离范围，策略的 ask 合并到原有命令审批。
        let _active = if call.approval_rule.is_some() && !binding.effect().command_approval() {
            let gate = self.approvals.as_ref().ok_or_else(|| {
                ToolError::not_executed("本次调用需要用户审批，当前回合没有审批通道，未执行")
            })?;
            let approval = Approval::Tool {
                source: binding.source(),
                tool: &call.request.name,
                directory: binding.directory(self),
                arguments: display_arguments(call.arguments),
            };
            let (active, _) = gate.request(&call, approval).await?;
            binding.authorize(self, call.snapshot).await?;
            if self.superseded.is_cancelled() {
                return Err(ToolError::not_executed(SUPERSEDED));
            }
            if !matches!(binding, Binding::Window(_)) {
                self.store
                    .start_approved_tool(call.step, false, "once", None)
                    .map_err(fatal)?;
            }
            Some(active)
        } else {
            None
        };
        binding.check_mode(&call)?;
        binding.execute(call).await
    }
}
