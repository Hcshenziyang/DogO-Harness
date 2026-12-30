//! 单一执行身份共享 MCP 和本机终端。各执行上下文独立保存文件与截图状态。
use super::skills::Library;
use super::{ApprovalGate, McpClient, RunCancellation, ToolCapabilities, TurnTools, terminal};
use crate::{
    agent::Preferences,
    config::{HostAccess, ToolCallPolicy},
    store::SqliteStore,
};
use std::sync::{Arc, Mutex};
use tokio::task::block_in_place;

pub struct ToolResources {
    web_search: Option<Arc<super::builtin::web_search::Client>>,
    policy: Arc<ToolCallPolicy>,
    global_skills: Option<Library>,
    pub sessions: Arc<terminal::Sessions>,
    store: SqliteStore,
    mcp: Mutex<Option<Arc<McpClient>>>,
    pub(crate) capabilities: ToolCapabilities,
}

impl ToolResources {
    pub(crate) fn new(
        store: SqliteStore,
        access: HostAccess,
        policy: ToolCallPolicy,
        capabilities: ToolCapabilities,
    ) -> Self {
        Self {
            web_search: super::builtin::web_search::Client::configured(&access).map(Arc::new),
            policy: Arc::new(policy),
            global_skills: match access {
                HostAccess::Local { data_dir } => Some(Library::global(data_dir)),
                _ => None,
            },
            store,
            sessions: Default::default(),
            mcp: Mutex::default(),
            capabilities,
        }
    }

    pub fn web_search_configured(&self) -> bool {
        self.web_search.is_some()
    }

    pub fn global_skills(&self) -> Result<&Library, String> {
        self.global_skills
            .as_ref()
            .ok_or_else(|| "全局技能仅供桌面客户端使用".into())
    }

    pub fn agent(&self, id: i64) -> rusqlite::Result<Arc<McpClient>> {
        block_in_place(|| {
            if self.store.default_agent()? != id {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            }
            let mut mcp = self.mcp.lock().unwrap();
            if let Some(existing) = mcp.as_ref() {
                return Ok(existing.clone());
            }
            let client = Arc::new(McpClient::load(id, self.store.clone())?);
            *mcp = Some(client.clone());
            Ok(client)
        })
    }

    pub(crate) fn turn(
        &self,
        agent: &crate::agent::Agent,
        workspace: Option<crate::workspace::Workspace>,
        approvals: Option<Arc<ApprovalGate>>,
        cancel: Arc<RunCancellation>,
    ) -> rusqlite::Result<TurnTools> {
        Ok(TurnTools {
            web_search: self.web_search.clone(),
            permissions: Default::default(),
            policy: self.policy.clone(),
            global_skills: self.global_skills.clone(),
            catalog: Default::default(),
            sessions: self.sessions.clone(),
            mcp: self.agent(agent.id)?,
            agent_id: agent.id,
            model: agent.settings.model.clone(),
            files: Default::default(),
            isolation: None,
            frame: Default::default(),
            cancel,
            superseded: Default::default(),
            store: self.store.clone(),
            workspace,
            project: None,
            preferences: Preferences::default(),
            approvals,
            capabilities: self.capabilities,
        })
    }

    pub(crate) async fn shutdown(&self) {
        self.sessions.shutdown().await;
        let client = self.mcp.lock().unwrap().take();
        if let Some(client) = client {
            client.shutdown().await;
        }
    }
}
