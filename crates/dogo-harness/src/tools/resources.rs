//! 复用每个助手的 MCP 连接和本机终端。不同回合独立保存文件访问状态。
use super::skills::Library;
use super::{ApprovalGate, McpClient, RunCancellation, ToolCapabilities, TurnTools, terminal};
use crate::{
    agent::Preferences,
    config::{HostAccess, ToolCallPolicy},
    store::SqliteStore,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::task::block_in_place;

pub struct ToolResources {
    policy: Arc<ToolCallPolicy>,
    global_skills: Option<Library>,
    pub sessions: Arc<terminal::Sessions>,
    store: SqliteStore,
    agents: Mutex<BTreeMap<i64, Arc<McpClient>>>,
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
            policy: Arc::new(policy),
            global_skills: match access {
                HostAccess::Local { data_dir } => Some(Library::global(data_dir)),
                _ => None,
            },
            store,
            sessions: Default::default(),
            agents: Mutex::default(),
            capabilities,
        }
    }

    pub fn global_skills(&self) -> Result<&Library, String> {
        self.global_skills
            .as_ref()
            .ok_or_else(|| "全局技能仅供桌面客户端使用".into())
    }

    pub fn agent(&self, id: i64) -> rusqlite::Result<Arc<McpClient>> {
        use std::collections::btree_map::Entry;
        block_in_place(|| {
            let mut agents = self.agents.lock().unwrap();
            Ok(Arc::clone(match agents.entry(id) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(Arc::new(McpClient::load(id, self.store.clone())?)),
            }))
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
            permission_mode: None,
            policy: self.policy.clone(),
            global_skills: self.global_skills.clone(),
            sessions: self.sessions.clone(),
            mcp: self.agent(agent.id)?,
            agent_id: agent.id,
            delegated: false,
            model: agent.settings.model.clone(),
            parent: None,
            temporary: None,
            files: Default::default(),
            cancel,
            superseded: Default::default(),
            store: self.store.clone(),
            #[cfg(feature = "memory")]
            memory: Mutex::new(if self.capabilities.memory {
                agent.settings.memory.clone()
            } else {
                String::new()
            }),
            isolated: None,
            workspace,
            project: None,
            preferences: Preferences::default(),
            approvals,
            capabilities: self.capabilities,
        })
    }

    pub(crate) async fn close_agent(&self, id: i64) {
        let client = self.agents.lock().unwrap().remove(&id);
        if let Some(client) = client {
            client.shutdown().await;
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.sessions.shutdown().await;
        let agents = std::mem::take(&mut *self.agents.lock().unwrap());
        for agent in agents.into_values() {
            agent.shutdown().await;
        }
    }
}
