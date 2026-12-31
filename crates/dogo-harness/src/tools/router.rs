//! 每次推理创建一个工具路由表。用同一个绑定生成模型声明、判断并发、复核授权并执行。
//! 只有这里需要知道内置工具与远端连接各自的调用方式。
use super::{
    PermissionMode, ToolSnapshot, TurnTools,
    builtin::{self, Builtin},
    function_definition,
    outcome::{Effect, Output, fatal, mcp_error},
};
use crate::config::ToolSource;
use dogo_agent::{EventSink, ToolCall, ToolError};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    sync::Arc,
};
use tokio::task::block_in_place;

/// 控制调用由会话状态机消费，普通工具不能占用这些名称。
const CONTROL_CALLS: &[&str] = &["recall_history", "supervisor_report"];

pub(crate) fn is_control_call(name: &str) -> bool {
    CONTROL_CALLS.contains(&name)
}

#[derive(Default)]
pub(super) struct ToolRouter(BTreeMap<String, Binding>);

impl ToolRouter {
    pub fn build(
        snapshot: &ToolSnapshot,
        remote: Vec<Arc<dogo_mcp::McpTool>>,
    ) -> Result<Self, String> {
        let mut router = Self::default();
        for tool in builtin::TOOLS {
            if tool.access.visible(snapshot) {
                router.register(Binding::Builtin(tool))?;
            }
        }
        for tool in remote {
            router.register(Binding::Mcp(tool))?;
        }
        Ok(router)
    }

    pub(super) fn register(&mut self, binding: Binding) -> Result<(), String> {
        let name = binding.name();
        // 外部工具不能冒用受助手开关控制的名称。
        if name.is_empty()
            || is_control_call(name)
            || (matches!(name, "web_search" | "git_query")
                && !matches!(binding, Binding::Builtin(_)))
            || ((super::computer::NAMES.contains(&name) || super::computer::DRIVER.contains(&name))
                && !matches!(binding, Binding::Window(_)))
        {
            return Err(format!("工具名称不可用 {name:?}"));
        }
        let Entry::Vacant(entry) = self.0.entry(name.to_owned()) else {
            return Err(format!("工具名称冲突 {name}，停止本次推理"));
        };
        entry.insert(binding);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&Binding> {
        self.0.get(name)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.0.retain(|name, _| keep(name));
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &Binding)> {
        self.0
            .iter()
            .map(|(name, binding)| (name.as_str(), binding))
    }

    pub fn has_mcp(&self) -> bool {
        self.0.values().any(|b| b.source() == ToolSource::Mcp)
    }

    pub fn definitions(&self, snapshot: &ToolSnapshot) -> Vec<Value> {
        self.0.values().map(|b| b.definition(snapshot)).collect()
    }

    /// 最终声明还包含控制调用，只能取交集，不能从声明新增执行权限。
    pub fn restrict_to(&mut self, definitions: &[Value]) {
        let names: BTreeSet<_> = definitions
            .iter()
            .filter_map(|d| d["name"].as_str())
            .collect();
        self.0.retain(|name, _| names.contains(name.as_str()));
    }
}

pub(super) enum Binding {
    Window(&'static str),
    Image(&'static super::ImageTool),
    Builtin(&'static Builtin),
    Mcp(Arc<dogo_mcp::McpTool>),
}

impl Binding {
    pub(super) fn purpose(&self) -> String {
        match self {
            Self::Builtin(tool) => tool.description.into(),
            Self::Window(name) => super::computer::definition(name)["description"]
                .as_str()
                .unwrap_or_default()
                .into(),
            Self::Image(tool) => tool.description.into(),
            Self::Mcp(tool) => super::catalog_purpose(
                tool.definition()["description"]
                    .as_str()
                    .unwrap_or_default(),
            ),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Window(name) => name,
            Self::Image(tool) => tool.name,
            Self::Builtin(tool) => tool.name,
            Self::Mcp(tool) => tool.name(),
        }
    }

    fn definition(&self, snapshot: &ToolSnapshot) -> Value {
        match self {
            Self::Window(name) => super::computer::definition(name),
            Self::Image(tool) => function_definition(
                tool.name,
                tool.description,
                serde_json::json!({
                    "type":"object","properties":{"image":{"type":"integer","minimum":1,"description":"消息标注的图片编号"}},
                    "required":["image"],"additionalProperties":false
                }),
            ),
            Self::Builtin(tool) => {
                function_definition(tool.name, tool.description, (tool.parameters)(snapshot))
            }
            Self::Mcp(tool) => tool.definition().clone(),
        }
    }

    pub fn source(&self) -> ToolSource {
        match self {
            Self::Window(_) | Self::Image(_) | Self::Builtin(_) => ToolSource::Builtin,
            Self::Mcp(_) => ToolSource::Mcp,
        }
    }

    pub fn effect(&self) -> Effect {
        match self {
            Self::Window("computer_read_window" | "computer_list_windows" | "computer_tools") => {
                Effect::ReadDocument
            }
            Self::Window(_) => Effect::Other,
            Self::Image(_) => Effect::ReadImage,
            Self::Builtin(tool) => tool.effect,
            Self::Mcp(_) => Effect::Other,
        }
    }

    pub fn directory<'a>(&self, tools: &'a TurnTools) -> Option<&'a str> {
        match self.effect() {
            Effect::ReadDocument if matches!(self, Self::Builtin(tool) if tool.name == "git_query") => {
                tools.workspace.as_ref().map(|w| w.root.as_str())
            }
            Effect::ReadFile
            | Effect::WriteFile
            | Effect::Relocate
            | Effect::Search
            | Effect::Command
            | Effect::StartService => tools.workspace.as_ref().map(|w| w.root.as_str()),
            _ => None,
        }
    }

    pub fn parallel(&self) -> bool {
        match self {
            Self::Window(_) | Self::Image(_) => false,
            Self::Builtin(tool) => tool.effect == Effect::ReadFile,
            Self::Mcp(tool) => tool.supports_parallel(),
        }
    }

    pub fn may_write_remote(&self) -> bool {
        matches!(self, Self::Mcp(tool) if !tool.read_only())
    }

    pub fn needs_retry_approval(
        &self,
        tools: &TurnTools,
        run_id: i64,
        digest: Option<&[u8; 32]>,
    ) -> Result<bool, ToolError> {
        match digest {
            Some(hash) => tools
                .store
                .has_unknown_tool(run_id, self.name(), hash)
                .map_err(fatal),
            None => Ok(false),
        }
    }

    /// 主任务与调度上限同时约束审批。未知的桌面子命令一律当作有副作用处理。
    pub fn confirmation(&self, mode: Option<PermissionMode>, args: &Value) -> Option<&'static str> {
        let desktop = matches!(self, Self::Window(_));
        let read = self.effect().is_read()
            || matches!(self, Self::Window("computer_call") if super::computer_history::is_read(args))
            || matches!(self, Self::Builtin(tool) if tool.name == "service_output");
        match mode {
            Some(PermissionMode::Manual) if !read => Some("手动审批"),
            Some(PermissionMode::Workspace) | None if desktop && !read => Some("桌面操作"),
            Some(PermissionMode::Workspace)
                if self.name() == "delete_file" || self.may_write_remote() =>
            {
                Some("工作区信任 · 删除或外部写入")
            }
            _ => None,
        }
    }

    /// 工具等待并发名额或审批时发生降权，不能再沿用旧的自动放行结论。
    pub fn check_mode(&self, call: &Call<'_>) -> Result<(), ToolError> {
        let mode = call.mode();
        if (mode == Some(PermissionMode::ReadOnly)
            && (!self.effect().is_read() || matches!(self, Self::Window(_))))
            || (call.approval_rule.is_none() && self.confirmation(mode, call.arguments).is_some())
        {
            return Err(ToolError::not_executed("任务权限已收紧，操作未执行"));
        }
        Ok(())
    }

    pub async fn authorize(
        &self,
        tools: &TurnTools,
        snapshot: &ToolSnapshot,
    ) -> Result<(), ToolError> {
        if tools.cancel.is_cancelled() {
            return Err(ToolError::not_executed("回合已取消，工具未执行"));
        }
        let mode = tools.permissions.for_snapshot(snapshot.mode);
        match self {
            Self::Window(_) => {
                if mode != Some(PermissionMode::ReadOnly)
                    && snapshot.computer_use
                    && tools.approvals.is_some()
                    && block_in_place(|| tools.store.tool_policy(tools.agent_id))
                        .map_err(fatal)?
                        .computer_use
                {
                    Ok(())
                } else {
                    Err(ToolError::not_executed("助手未获 Computer Use 授权"))
                }
            }
            Self::Image(_) if snapshot.images.is_some() => Ok(()),
            Self::Image(_) => Err(ToolError::not_executed("当前上下文没有可用图片")),
            Self::Builtin(tool) => {
                block_in_place(|| tool.access.authorize(tool.name, snapshot, tools))
            }
            Self::Mcp(tool) => {
                if mode != Some(PermissionMode::ReadOnly) && tools.mcp.authorized(tool).await {
                    Ok(())
                } else {
                    Err(ToolError::not_executed(format!(
                        "本次请求没有可用的已授权工具 {}，调用未发出",
                        tool.name()
                    )))
                }
            }
        }
    }

    pub async fn execute(&self, call: Call<'_>) -> Result<Output, ToolError> {
        match self {
            Self::Window(_) => {
                call.tools
                    .approvals
                    .as_ref()
                    .ok_or_else(|| ToolError::not_executed("窗口授权失效"))?
                    .window
                    .execute(call)
                    .await
            }
            Self::Image(tool) => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Args {
                    image: usize,
                }
                let args: Args = call.parse()?;
                let (chat, id) = call
                    .snapshot
                    .images
                    .as_ref()
                    .and_then(|(chat, images)| images.get(&args.image).map(|id| (*chat, id)))
                    .ok_or_else(|| ToolError::not_executed("图片编号不在本次上下文中"))?;
                let data = block_in_place(|| call.tools.store.image(chat, id)).map_err(fatal)?;
                let process = tool.process;
                tokio::task::spawn_blocking(move || process(&data))
                    .await
                    .map_err(fatal)?
                    .map(Output::Text)
                    .map_err(ToolError::failed)
            }
            Self::Builtin(tool) => (tool.invoke)(call).await,
            Self::Mcp(tool) => {
                // 审批不占据服务并发名额。排队期间可能撤权或换连接，发送前必须再次核对。
                let _permit = tool.permit().await.map_err(ToolError::not_executed)?;
                self.authorize(call.tools, call.snapshot).await?;
                if call.tools.superseded.is_cancelled() {
                    return Err(ToolError::not_executed(super::SUPERSEDED));
                }
                // 并行调用也可能使用同一服务。等待名额时若出现新的未知结果，
                // 先退回本次调用，下次再按审批路径处理，不能占用名额等人确认。
                if call.approval_rule.is_none()
                    && self.needs_retry_approval(call.tools, call.run_id, call.digest)?
                {
                    return Err(ToolError::not_executed(
                        "排队期间相同工具调用出现未知结果，重试前请先核实并申请审批",
                    ));
                }
                self.check_mode(&call)?;
                tool.call(call.arguments)
                    .await
                    .map(Output::Text)
                    .map_err(mcp_error)
            }
        }
    }
}

/// 策略、审批和执行共享已解析的同一个 JSON 对象。处理器只能消费服务端保存的参数。
pub(super) struct Call<'a> {
    pub tools: &'a TurnTools,
    pub snapshot: &'a ToolSnapshot,
    pub run_id: i64,
    pub step: i64,
    pub request: &'a ToolCall,
    pub events: &'a dyn EventSink,
    pub arguments: &'a Value,
    pub digest: Option<&'a [u8; 32]>,
    pub approval_rule: Option<&'a str>,
}

impl Call<'_> {
    pub fn mode(&self) -> Option<PermissionMode> {
        self.tools.permissions.for_snapshot(self.snapshot.mode)
    }

    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, ToolError> {
        T::deserialize(self.arguments)
            .map_err(|e| ToolError::not_executed(format!("工具参数不是有效 JSON 或字段不符：{e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_refuses_control_names_and_duplicate_bindings() {
        let mut router = ToolRouter::default();
        let first = &builtin::TOOLS[0];
        router.register(Binding::Builtin(first)).unwrap();
        assert!(router.register(Binding::Builtin(first)).is_err());
        assert_eq!(router.0.len(), 1);
        static CONTROL: Builtin = Builtin {
            name: "supervisor_report",
            ..builtin::TOOLS[0]
        };
        assert!(router.register(Binding::Builtin(&CONTROL)).is_err());
        static IMPOSTOR: Builtin = Builtin {
            name: "computer_read_window",
            ..builtin::TOOLS[0]
        };
        assert!(router.register(Binding::Builtin(&IMPOSTOR)).is_err());
        assert!(router.get(first.name).is_some());
    }
}
