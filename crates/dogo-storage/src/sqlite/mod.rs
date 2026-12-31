//! 共享的 SQLite 连接。各类记录的读写分别在对应的子模块中实现。
mod agents;
mod backup;
mod changes;
mod conversations;
mod deliveries;
mod diagnostics;
mod discussions;
mod documents;
pub use deliveries::*;
mod jobs;
mod knowledge;
mod migrations;
mod permissions;
mod projects;
mod recovery;
mod regeneration;
mod runs;
mod search;
mod supervisor;
pub use supervisor::ReviewPages;
mod tasks;
pub use tasks::{Continuation, LinkedTask, TaskContext};
mod timeline;
pub use timeline::TurnTrace;
mod tools;
mod transcript;

pub use changes::Pick;
pub use conversations::{ConversationPage, ConversationQuery, SaveCheckpoint};
pub use permissions::{ExecutionRules, Grant};
pub use recovery::{RecoveredExchange, RecoveredOutput};
pub use runs::{ImageAttachment, RunPage, RunQuery, StepKind, StepStart};

use rusqlite::{Connection, Result};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
    supervisor_root: Option<String>,
    profile: Option<Arc<diagnostics::Profile>>,
    documents: Option<String>,
    memory_documents: bool,
    default_workspace: Option<crate::workspace::Workspace>,
    // 普通会话首次执行时才打开默认目录，等待系统授权时不持有主库连接。
    pending_home: Arc<Mutex<Option<std::path::PathBuf>>>,
}

impl SqliteStore {
    /// 打开本地数据库并初始化会话表、消息表及其外键约束。
    pub fn open(path: &Path, default_model: &str) -> Result<Self> {
        let mut db = Connection::open(path)?;
        migrations::apply(&mut db, default_model)?;
        let store = Self {
            supervisor_root: supervisor::data_root(&db),
            profile: diagnostics::Profile::install(&mut db)?,
            connection: Arc::new(Mutex::new(db)),
            documents: None,
            memory_documents: false,
            default_workspace: None,
            pending_home: Default::default(),
        };
        if store.supervisor_root.is_some() {
            // 策略文档损坏不应妨碍打开会话。下一次运行仍会重新读取并报告错误。
            store.supervisor_policy()?;
        }
        Ok(store)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .expect("SQLite connection mutex poisoned")
    }
}
