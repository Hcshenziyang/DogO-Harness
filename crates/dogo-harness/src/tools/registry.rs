//! 复用每个助手的 MCP 连接、并发名额和本机终端。不同回合独立保存文件访问状态。
use super::skills::Library;
use super::{CommandGate, McpClient, RunCancellation, TurnTools, terminal};
use crate::{agent::Preferences, config::HostAccess, store::SqliteStore};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::task::block_in_place;

pub struct AgentToolRegistry {
    global_skills: Option<Library>,
    pub sessions: Arc<terminal::Sessions>,
    store: SqliteStore,
    agents: Mutex<BTreeMap<i64, Arc<McpClient>>>,
    limits: Mutex<BTreeMap<(i64, usize), Arc<tokio::sync::Semaphore>>>,
}

impl AgentToolRegistry {
    pub(crate) fn new(store: SqliteStore, access: HostAccess) -> Self {
        Self {
            global_skills: match access {
                HostAccess::Local { data_dir } => Some(Library::global(data_dir)),
                _ => None,
            },
            store,
            sessions: Default::default(),
            agents: Mutex::default(),
            limits: Default::default(),
        }
    }

    pub fn global_skills(&self) -> Result<&Library, String> {
        self.global_skills
            .as_ref()
            .ok_or_else(|| "全局技能仅供桌面客户端使用".into())
    }

    pub(crate) async fn permit(
        &self,
        agent: i64,
        limit: usize,
    ) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, tokio::sync::AcquireError> {
        if limit == 0 {
            return Ok(None);
        }
        let gate = self
            .limits
            .lock()
            .unwrap()
            .entry((agent, limit))
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(limit)))
            .clone();
        gate.acquire_owned().await.map(Some)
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
        workspace_root: Option<String>,
        commands: Option<Arc<CommandGate>>,
        cancel: Arc<RunCancellation>,
    ) -> rusqlite::Result<TurnTools> {
        Ok(TurnTools {
            global_skills: self.global_skills.clone(),
            sessions: self.sessions.clone(),
            mcp: self.agent(agent.id)?,
            agent_id: agent.id,
            model: agent.settings.model.clone(),
            parent: None,
            temporary: None,
            files: Default::default(),
            cancel,
            store: self.store.clone(),
            memory: Mutex::new(agent.settings.memory.clone()),
            isolated: None,
            workspace_root,
            workspace: None,
            project: None,
            preferences: Preferences::default(),
            commands,
        })
    }

    pub(crate) async fn shutdown(&self) {
        self.sessions.shutdown().await;
        let agents = std::mem::take(&mut *self.agents.lock().unwrap());
        for agent in agents.into_values() {
            agent.shutdown().await;
        }
    }
}
