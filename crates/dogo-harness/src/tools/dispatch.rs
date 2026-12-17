//! 所有普通工具走相同的调用顺序。先按本步路由和实时授权准备，再执行策略、审批和记账。
//! 一次调用对应一个步骤，成功与否和返回内容分开处理，结果按原 call_id 顺序交还。
use super::{
    ToolSnapshot, TurnTools,
    approval::Approval,
    arguments::{Arguments, display_arguments},
    outcome::{Effect, Failure, Output, ToolResult},
    parse,
    router::{Binding, Call},
};
use crate::{
    config::{Action, ToolDecision},
    steps::StepLog,
    store::StepKind,
};
use futures_util::future::join_all;
use serde_json::{Value, json};

pub(crate) struct ToolRequest<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments: &'a str,
}

struct Prepared<'a> {
    binding: &'a Binding,
    arguments: Value,
    decision: ToolDecision<'a>,
}

impl Prepared<'_> {
    fn kind(&self) -> StepKind {
        match self.decision.action {
            Action::Ask => StepKind::Approval,
            Action::Allow if self.binding.effect().command_approval() => StepKind::Approval,
            _ => StepKind::Tool,
        }
    }

    /// 记录路径或命令摘要。策略审计只保留来源和规则，绝不把整份审批参数写入详情。
    fn detail(&self, root: Option<&str>) -> Option<String> {
        let args = &self.arguments;
        let mut detail = match self.binding.effect() {
            _ if self.decision.action == Action::Deny => json!({}),
            Effect::Command | Effect::StartService => {
                json!({"command":args["command"].as_str(), "cwd":root})
            }
            Effect::ReadFile | Effect::WriteFile | Effect::Relocate => {
                json!({"path":args["path"].as_str(), "root":root})
            }
            Effect::Search => json!({"root":root,"path":args["path"].as_str().unwrap_or(".")}),
            Effect::ReadDocument | Effect::WriteDocument => json!({"name":args["name"].as_str()}),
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
        requests: &[ToolRequest<'_>],
        snapshot: &ToolSnapshot,
    ) -> rusqlite::Result<Vec<ToolResult>> {
        let mut results = Vec::with_capacity(requests.len());
        let parallel =
            |r: &ToolRequest<'_>| snapshot.router.get(r.name).is_some_and(Binding::parallel);
        // 只合并连续的可并行操作，保持串行工具前后的顺序。
        for group in requests.chunk_by(|a, b| parallel(a) && parallel(b)) {
            let pending = group
                .iter()
                .map(|request| self.invoke(run_id, request, snapshot));
            for result in join_all(pending).await {
                results.push(result?);
            }
        }
        Ok(results)
    }

    async fn prepare<'a>(
        &'a self,
        request: &ToolRequest<'_>,
        snapshot: &'a ToolSnapshot,
    ) -> Result<Prepared<'a>, String> {
        let binding = snapshot
            .router
            .get(request.name)
            .ok_or_else(|| format!("本次请求没有可用的已授权工具 {}，调用未发出", request.name))?;
        binding.authorize(self, snapshot).await?;
        let Arguments(arguments) = parse(request.arguments)?;
        let decision = self.policy.decide(
            binding.source(),
            request.name,
            self.agent_id,
            self.workspace.as_ref().map(|space| space.id),
            &arguments,
        );
        Ok(Prepared {
            binding,
            arguments,
            decision,
        })
    }

    async fn invoke(
        &self,
        run_id: i64,
        request: &ToolRequest<'_>,
        snapshot: &ToolSnapshot,
    ) -> rusqlite::Result<ToolResult> {
        let prepared = self.prepare(request, snapshot).await;
        let (kind, effect, detail) = match &prepared {
            Ok(call) => (
                call.kind(),
                call.binding.effect(),
                call.detail(call.binding.directory(self)),
            ),
            Err(_) => (StepKind::Tool, Effect::Other, None),
        };
        let step = self.store.begin_step(
            run_id,
            self.agent_id,
            kind,
            request.name,
            Some(request.call_id),
            detail.as_deref(),
        )?;
        let result = match prepared {
            Ok(call) => {
                self.execute_checked(run_id, step, request.name, snapshot, call)
                    .await
            }
            Err(error) => Err(Failure::Failed(error)),
        };
        let (outcome, audit) = ToolResult::recorded(effect, result);
        self.store
            .finish_tool(step, outcome.status(), audit.as_deref(), &outcome.text)?;
        Ok(outcome)
    }

    async fn execute_checked(
        &self,
        run_id: i64,
        step: i64,
        name: &str,
        snapshot: &ToolSnapshot,
        call: Prepared<'_>,
    ) -> Result<Output, Failure> {
        let Prepared {
            binding,
            arguments,
            decision,
        } = call;
        if self.superseded.is_cancelled() {
            return Ok(Output::superseded());
        }
        let approval_rule = match decision.action {
            Action::Deny => {
                return Err(format!(
                    "工具策略 {} 拒绝调用 {name}，未执行。请勿重试。",
                    decision.rule
                )
                .into());
            }
            Action::Ask => Some(decision.rule),
            Action::Allow => None,
        };
        // 命令需要显示真实执行目标和隔离范围，策略的 ask 合并到原有命令审批。
        let _active = if approval_rule.is_some() && !binding.effect().command_approval() {
            let gate = self
                .approvals
                .as_ref()
                .ok_or("本次调用需要用户审批，当前回合没有审批通道，未执行")?;
            let approval = Approval::Tool {
                source: binding.source(),
                tool: name,
                directory: binding.directory(self),
                arguments: display_arguments(&arguments),
            };
            let Some((active, _)) = gate.request(self, step, approval, approval_rule).await? else {
                return Ok(Output::superseded());
            };
            binding.authorize(self, snapshot).await?;
            if self.superseded.is_cancelled() {
                return Ok(Output::superseded());
            }
            self.store
                .start_approved_tool(step, false, "once", None)
                .map_err(|e| e.to_string())?;
            Some(active)
        } else {
            None
        };
        binding
            .execute(Call {
                tools: self,
                snapshot,
                run_id,
                step,
                arguments: &arguments,
                approval_rule,
            })
            .await
    }
}
