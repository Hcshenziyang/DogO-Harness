//! 工具入口。ToolResources 管理跨回合连接，TurnTools 绑定本轮执行身份，
//! ToolSnapshot 固定单次推理的能力上限。所有普通调用统一经 dispatch 复核并记账。
mod access;
mod approval;
mod arguments;
mod builtin;
mod command;
mod computer;
mod computer_history;
pub(crate) use computer_history::resume_note;
mod desktop;
mod dispatch;
pub(crate) mod git;
pub mod guest;
mod isolated;
pub(crate) use isolated::Isolation;
mod outcome;
mod permission;
pub(crate) use permission::LivePermissionMode;
pub use permission::PermissionMode;
mod resources;
mod router;
mod runtime;
pub mod skills;
mod snapshot;
mod terminal;
pub(crate) mod workspace_source;

use crate::{
    agent::Preferences,
    cancellation::RunCancellation,
    store::SqliteStore,
    workspace::{self, ChangeSet},
};

pub(crate) use approval::ApprovalGate;
pub(crate) use builtin::RUN_COMMAND;
pub(crate) use command::command_report;
pub use dogo_mcp::{McpError, MissingBinding, ServerConfig};
pub type McpClient = dogo_mcp::McpClient<SqliteStore>;
pub use outcome::{Effect, ToolResult};
pub use resources::ToolResources;
pub(crate) use router::is_control_call;
pub(crate) use snapshot::{Catalog, ToolInfo};
pub use snapshot::{ToolScope, ToolSnapshot};
pub use terminal::TerminalStart;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

/// Skill 头部和远端 MCP 描述都是外部输入。对常见的路径、凭据及长标识符
/// 整条省略，仅在在线目录显示短用途，不改动执行侧的原始定义。
fn catalog_purpose(text: &str) -> String {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let sensitive = [
        "secret",
        "password",
        "bearer ",
        "authorization",
        "api_key",
        "api-key",
        "sk-",
        "密钥",
        "令牌",
        "密码",
    ];
    if text.chars().any(char::is_control)
        || text.contains(['/', '\\', '@', '=', '{', '}'])
        || sensitive.iter().any(|word| lower.contains(word))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| s.len() >= 32)
    {
        return String::new();
    }
    text.chars().take(120).collect()
}

/// 恢复规则从执行效果派生，新增只读工具无需同步修改中断判定。
pub(crate) fn read_only_names() -> impl Iterator<Item = &'static str> {
    builtin::TOOLS
        .iter()
        .filter(|tool| tool.effect.is_read())
        .map(|tool| tool.name)
        .chain([
            "computer_read_window",
            "computer_list_windows",
            "computer_tools",
        ])
}

pub const SUPERSEDED: &str = "用户已补充指令，原操作未执行。请依据最新要求重新判断。";

/// 本机只读图片处理器。插件只收到选中图片的字节，不能要求宿主读取任意路径。
pub struct ImageTool {
    pub name: &'static str,
    pub description: &'static str,
    pub process: fn(&[u8]) -> Result<String, String>,
}

/// 运行环境允许的能力上限，具体操作仍要复核当前助手与项目授权。
#[derive(Clone, Copy, Default)]
pub(crate) struct ToolCapabilities {
    pub(crate) computer_driver: bool,
    pub(crate) image_tool: Option<&'static ImageTool>,
    pub(crate) background: bool,
}

/// 仅保存一次执行需要的资源。每次请求的可用能力由 snapshot 另行计算。
pub struct TurnTools {
    web_search: Option<Arc<builtin::web_search::Client>>,
    permissions: permission::Permissions,
    policy: Arc<crate::config::ToolCallPolicy>,
    global_skills: Option<skills::Library>,
    catalog: std::sync::Mutex<Option<Catalog>>,
    sessions: Arc<terminal::Sessions>,
    cancel: Arc<RunCancellation>,
    /// 当前步骤的调用已过期。只在开始操作前或等待审批时检查。
    pub(crate) superseded: tokio_util::sync::CancellationToken,
    files: Arc<workspace::FileAccess>,
    isolation: Option<isolated::Overlay>,
    // 截图只保留在发起调用的上下文，不使用跨执行者共享的审批通道存放。
    frame: std::sync::Mutex<Option<String>>,
    agent_id: i64,
    model: String,
    store: SqliteStore,
    mcp: Arc<McpClient>,
    pub(crate) workspace: Option<crate::workspace::Workspace>,
    pub(crate) project: Option<i64>,
    pub(crate) preferences: Preferences,
    pub(crate) approvals: Option<Arc<ApprovalGate>>,
    pub(crate) capabilities: ToolCapabilities,
}

impl TurnTools {
    /// 用户授权优先。调度器只能控制当前执行上下文，不能修改共享的主任务权限。
    pub(crate) fn permission_mode(&self) -> Option<PermissionMode> {
        self.permissions.effective()
    }

    pub(crate) fn set_permission_mode(&mut self, mode: Option<LivePermissionMode>) {
        self.permissions.main = mode;
    }

    pub(crate) fn set_execution_model(&mut self, model: &str) {
        model.clone_into(&mut self.model);
    }

    pub(crate) fn set_limit(&mut self, mode: Option<PermissionMode>) {
        self.permissions.limit = mode;
    }

    pub(crate) fn has_pending_frame(&self) -> bool {
        self.frame.lock().unwrap().is_some()
    }

    pub(crate) fn take_frame(&self) -> Option<String> {
        let frame = self.frame.lock().unwrap().take()?;
        self.policy_at(self.permission_mode())
            .ok()?
            .computer_use
            .then_some(frame)
    }

    pub fn project_id(&self) -> Option<i64> {
        self.project
    }
    pub fn superseded(&self) -> bool {
        self.superseded.is_cancelled()
    }
    pub(crate) fn track(&mut self, run: i64) {
        let store = self.store.clone();
        self.files = Arc::new(workspace::FileAccess::tracked(move |changes| {
            match changes {
                ChangeSet::Direct(delta) => store.record_change(run, delta),
                ChangeSet::Batch(batch) => store.record_batch(run, batch),
            }
            .map_err(Into::into)
        }));
    }
}

fn parse<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    serde_json::from_str(input).map_err(|e| format!("工具参数不是有效 JSON 或字段不符：{e}"))
}

pub fn function_definition(name: &str, description: &str, parameters: impl Serialize) -> Value {
    json!({ "type": "function", "name": name, "description": description, "parameters": parameters, "strict": false })
}

#[cfg(test)]
mod tests;
