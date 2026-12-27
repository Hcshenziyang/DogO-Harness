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
pub mod guest;
mod outcome;
mod permission;
pub(crate) use permission::LivePermissionMode;
pub use permission::PermissionMode;
mod resources;
mod router;
mod runtime;
pub mod skills;
mod snapshot;
pub(crate) use snapshot::DelegationMode;
mod task;
mod terminal;
pub use task::TaskAccess;
pub(crate) use task::TaskLimits;

use crate::{
    agent::{Preferences, Temporary},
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
pub use snapshot::{ToolScope, ToolSnapshot};
pub use terminal::TerminalStart;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::sync::Arc;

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

pub const DELEGATE_TASK: &str = "delegate_task";

/// 固定父助手委派时允许的上限，子助手每次调用还要核对双方当前的权限。
#[derive(Clone, Copy)]
struct DelegatedGrants {
    agent_id: i64,
    command: bool,
    read_only: bool,
    read: bool,
    write: bool,
}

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
    pub(crate) workflow: bool,
    pub(crate) background: bool,
}

/// 仅保存一次执行需要的资源。每次请求的可用能力由 snapshot 另行计算。
pub struct TurnTools {
    pub(crate) invitation_id: Option<i64>,
    pub(crate) task: Option<TaskLimits>,
    /// None 表示提交时没有选模式，沿用助手原有授权规则。
    permission_mode: Option<LivePermissionMode>,
    policy: Arc<crate::config::ToolCallPolicy>,
    global_skills: Option<skills::Library>,
    sessions: Arc<terminal::Sessions>,
    cancel: Arc<RunCancellation>,
    /// 当前步骤的调用已过期。只在开始操作前或等待审批时检查。
    pub(crate) superseded: tokio_util::sync::CancellationToken,
    parent: Option<DelegatedGrants>,
    pub(crate) temporary: Option<Temporary>,
    files: Arc<workspace::FileAccess>,
    agent_id: i64,
    pub(crate) delegated: bool,
    model: String,
    store: SqliteStore,
    mcp: Arc<McpClient>,
    isolated: Option<String>,
    pub(crate) workspace: Option<crate::workspace::Workspace>,
    pub(crate) project: Option<i64>,
    pub(crate) preferences: Preferences,
    pub(crate) approvals: Option<Arc<ApprovalGate>>,
    pub(crate) capabilities: ToolCapabilities,
}

impl TurnTools {
    /// 提交时的模式，None 表示沿用助手原有授权规则。
    pub(crate) fn permission_mode(&self) -> Option<PermissionMode> {
        self.permission_mode.as_ref().map(LivePermissionMode::get)
    }

    /// 安装本轮的模式信号。None 表示提交时没有选模式，沿用助手原有授权规则。
    pub(crate) fn set_permission_mode(&mut self, mode: Option<LivePermissionMode>) {
        self.permission_mode = mode;
    }

    pub fn temporary_role(&self) -> Option<&Temporary> {
        self.temporary.as_ref()
    }
    pub fn project_id(&self) -> Option<i64> {
        self.project
    }
    pub fn superseded(&self) -> bool {
        self.superseded.is_cancelled()
    }
    pub(crate) fn inherit_async(&mut self, parent: i64, read: bool) {
        self.delegated = true;
        self.parent = Some(DelegatedGrants {
            agent_id: parent,
            read,
            command: false,
            write: false,
            read_only: true,
        });
    }
    pub(crate) fn inherit(&mut self, parent: i64, snapshot: &ToolSnapshot, read_only: bool) {
        self.parent = Some(DelegatedGrants {
            agent_id: parent,
            command: snapshot.command_root.is_some(),
            read_only,
            read: snapshot.read_root.is_some(),
            write: snapshot.write_root.is_some() && !read_only,
        });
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

    pub fn isolate(&mut self, root: Option<String>) {
        self.files = Default::default();
        self.isolated = root;
        if let Some(limit) = &mut self.parent
            && self.isolated.is_none()
        {
            limit.write = false;
            limit.read = false;
        }
    }

    pub(crate) fn proposals(&self) -> Result<Vec<workspace::Proposal>, String> {
        match &self.isolated {
            Some(root) => self.files.proposals(root).map_err(|e| e.to_string()),
            None => Ok(Vec::new()),
        }
    }

    pub fn delivery_text(&self, path: &str) -> Result<String, String> {
        let root = self.isolated.as_deref().ok_or("交付检查缺少独立工作目录")?;
        if !self
            .effective_policy()
            .map_err(|e| e.to_string())?
            .read_file
            || !self.attached().map_err(|e| e.to_string())?
        {
            return Err("交付检查需要工作目录读取权限".into());
        }
        workspace::read(root, path).map_err(|e| format!("无法读取 {path} · {e}"))
    }

    pub fn inspected(&self, path: &str) -> bool {
        self.isolated
            .as_deref()
            .is_some_and(|root| self.files.inspected(root, path))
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
