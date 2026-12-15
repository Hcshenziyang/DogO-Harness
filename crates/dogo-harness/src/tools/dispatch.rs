//! 内置与 MCP 共用的调用边界。先记录请求，再按快照和最新授权分派。
//! 真实结果与审计摘要分开保存，回传模型时仍按请求顺序配对。
use super::{
    DELEGATE_TASK, ToolSnapshot, TurnTools,
    builtin::{self, Call},
    outcome::{Effect, Failure, Output, ToolResult},
    parse,
};
use crate::steps::StepLog;
use futures_util::future::join_all;
use serde_json::{Value, json};
use tokio::task::block_in_place;

pub(crate) struct ToolRequest<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments: &'a str,
}

impl ToolRequest<'_> {
    fn parallel(&self, snapshot: &ToolSnapshot) -> bool {
        if let Some(tool) = builtin::find(self.name) {
            return tool.effect == Effect::ReadFile && tool.access.visible(snapshot);
        }
        snapshot.mcp.supports_parallel(self.name)
    }

    pub(crate) fn detail(&self, root: Option<&str>) -> Option<String> {
        let args: Value = serde_json::from_str(self.arguments).ok()?;
        if self.name == DELEGATE_TASK {
            return Some(format!("目标助手 {}", args.get("agent_id")?.as_i64()?));
        }
        match builtin::find(self.name)?.effect {
            Effect::Command | Effect::StartService => {
                Some(json!({"command":args.get("command")?.as_str()?,"cwd":root}).to_string())
            }
            Effect::ReadFile | Effect::WriteFile | Effect::Relocate => {
                Some(json!({"path":args.get("path")?.as_str()?, "root":root}).to_string())
            }
            Effect::Search => {
                Some(json!({"root":root,"path":args["path"].as_str().unwrap_or(".")}).to_string())
            }
            Effect::ReadDocument | Effect::WriteDocument => {
                Some(args.get("name")?.as_str()?.to_owned())
            }
            Effect::StopService | Effect::Other => None,
        }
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
        // 只合并连续的可并行读。写操作仍按模型给出的次序逐个完成。
        for group in requests.chunk_by(|a, b| a.parallel(snapshot) && b.parallel(snapshot)) {
            let pending = group
                .iter()
                .map(|request| self.invoke(run_id, request, snapshot));
            for result in join_all(pending).await {
                results.push(result?);
            }
        }
        Ok(results)
    }

    async fn invoke(
        &self,
        run_id: i64,
        request: &ToolRequest<'_>,
        snapshot: &ToolSnapshot,
    ) -> rusqlite::Result<ToolResult> {
        let detail = request.detail(self.isolated.as_deref().or(self.workspace_root.as_deref()));
        let builtin = builtin::find(request.name);
        let kind = if builtin
            .is_some_and(|tool| matches!(tool.effect, Effect::Command | Effect::StartService))
        {
            crate::store::StepKind::Approval
        } else {
            crate::store::StepKind::Tool
        };
        let step = self.store.begin_step(
            run_id,
            self.agent_id,
            kind,
            request.name,
            Some(request.call_id),
            detail.as_deref(),
        )?;
        let (effect, result) = if let Some(tool) = builtin {
            let allowed = block_in_place(|| tool.access.authorize(tool.name, snapshot, self));
            let result = match allowed {
                Ok(()) => {
                    (tool.invoke)(Call {
                        tools: self,
                        snapshot,
                        run_id,
                        step,
                        arguments: request.arguments,
                    })
                    .await
                }
                Err(error) => Err(error),
            };
            (tool.effect, result.map_err(Failure::Failed))
        } else {
            (
                Effect::Other,
                self.invoke_mcp(request, snapshot).await.map(Output::text),
            )
        };
        let (outcome, audit) = ToolResult::recorded(effect, result);
        self.store
            .finish_tool(step, outcome.status(), audit.as_deref(), &outcome.text)?;
        Ok(outcome)
    }

    async fn invoke_mcp(
        &self,
        request: &ToolRequest<'_>,
        snapshot: &ToolSnapshot,
    ) -> Result<String, Failure> {
        let name = request.name;
        if !self.mcp_allowed().map_err(|e| e.to_string())? {
            return Err(format!("本次请求没有可用的已授权工具 {name}，调用未发出").into());
        }
        // permit 只接受该快照实际发布的名称。排队期间绑定或授权可能被替换。
        let _permit = snapshot.mcp.permit(name).await?;
        if !self.mcp_allowed().map_err(|e| e.to_string())?
            || !self.mcp.authorized(name, &snapshot.mcp).await
        {
            return Err(format!("本次请求没有可用的已授权工具 {name}，调用未发出").into());
        }
        snapshot
            .mcp
            .call(name, &parse(request.arguments)?)
            .await
            .map_err(Into::into)
    }
}
