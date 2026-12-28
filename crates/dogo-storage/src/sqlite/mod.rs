//! 共享的 SQLite 连接。各类记录的读写分别在对应的子模块中实现。
mod agents;
mod assistance;
mod backup;
mod changes;
mod conversations;
mod deliveries;
mod diagnostics;
mod documents;
pub use deliveries::*;
mod graph;
mod jobs;
mod knowledge;
mod migrations;
mod permissions;
mod projects;
mod recovery;
mod regeneration;
mod runs;
mod search;
mod session_records;
mod tasks;
pub use tasks::{PlanWrite, TaskBinding};
mod tools;
mod transcript;

pub use assistance::AssistantRecord;
pub use changes::Pick;
pub use conversations::{ConversationPage, ConversationQuery, SaveCheckpoint};
pub use graph::{GraphAction, Node, Rework};
pub use permissions::{ExecutionRules, Grant};
pub use recovery::{RecoveredExchange, RecoveredOutput};
pub use runs::{ImageAttachment, RunPage, RunQuery, StepKind, StepStart};
pub use session_records::SessionRecord;

use rusqlite::{Connection, Result};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
    profile: Option<Arc<diagnostics::Profile>>,
    documents: Option<String>,
    memory_documents: bool,
    default_workspace: Option<crate::workspace::Workspace>,
}

impl SqliteStore {
    /// 打开本地数据库并初始化会话表、消息表及其外键约束。
    pub fn open(path: &Path, default_model: &str) -> Result<Self> {
        let mut db = Connection::open(path)?;
        migrations::apply(&mut db, default_model)?;
        Ok(Self {
            profile: diagnostics::Profile::install(&mut db)?,
            connection: Arc::new(Mutex::new(db)),
            documents: None,
            memory_documents: false,
            default_workspace: None,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .expect("SQLite connection mutex poisoned")
    }
}
