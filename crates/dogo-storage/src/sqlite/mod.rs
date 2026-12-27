//! 共享的 SQLite 连接。各类记录的读写分别在对应的子模块中实现。
mod agents;
mod assistance;
mod backup;
mod changes;
mod conversations;
mod deliveries;
mod documents;
pub use deliveries::*;
mod graph;
mod jobs;
mod knowledge;
mod permissions;
mod projects;
mod recovery;
mod regeneration;
mod runs;
mod session_records;
mod tasks;
pub use tasks::{PlanWrite, TaskBinding};
mod tools;
mod transcript;

pub use assistance::AssistantRecord;
pub use changes::Pick;
pub use conversations::SaveCheckpoint;
pub use graph::{GraphAction, Node, Rework};
pub use permissions::{ExecutionRules, Grant};
pub use recovery::{RecoveredExchange, RecoveredOutput};
pub use runs::{StepKind, StepStart};
pub use session_records::SessionRecord;

use crate::agent::DEFAULT_AGENT_ID;
use rusqlite::{Connection, Result, params};
use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

const CREATE_MESSAGES: &str = "CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    agent_id INTEGER NOT NULL REFERENCES agents(id),
    position INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (conversation_id, position)
);";

#[derive(Clone)]
pub struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
    documents: Option<String>,
    memory_documents: bool,
    default_workspace: Option<crate::workspace::Workspace>,
}

impl SqliteStore {
    /// 打开本地数据库并初始化会话表、消息表及其外键约束。
    pub fn open(path: &Path, default_model: &str) -> Result<Self> {
        let mut db = Connection::open(path)?;
        // 旧表的主键会复用已删除的 ID。迁移时让 messages 的外键继续指向正式表名。
        db.execute_batch("PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON;")?;
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agents (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                model TEXT NOT NULL,
                instructions TEXT NOT NULL DEFAULT '',
                memory TEXT NOT NULL DEFAULT '',
                revision INTEGER NOT NULL DEFAULT 1,
                preferences TEXT NOT NULL DEFAULT '{}'
            );",
        )?;
        if !tx.column_exists(None, "agents", "preferences")? {
            tx.execute_batch(
                "ALTER TABLE agents ADD COLUMN preferences TEXT NOT NULL DEFAULT '{}';",
            )?;
        }
        agents::init(&tx)?;
        tx.execute(
            "INSERT INTO agents (id, name, model) VALUES (?1, '默认助手', ?2)
             ON CONFLICT(id) DO NOTHING",
            params![DEFAULT_AGENT_ID, default_model],
        )?;
        let old_schema: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations')
             WHERE name = 'title' AND \"notnull\" = 1)",
            [],
            |row| row.get(0),
        )?;
        if old_schema {
            tx.execute_batch("ALTER TABLE conversations RENAME TO conversations_old;")?;
        }
        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS conversations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                default_agent_id INTEGER NOT NULL DEFAULT 1 REFERENCES agents(id),
                title TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
            );
        ",
        )?;
        tx.execute_batch(CREATE_MESSAGES)?;
        if old_schema {
            tx.execute_batch(
                "INSERT INTO conversations (id, title, created_at, updated_at)
                SELECT id, CASE WHEN title = '新对话' AND NOT EXISTS
                    (SELECT 1 FROM messages WHERE conversation_id = c.id) THEN NULL ELSE title END,
                    created_at, updated_at FROM conversations_old c;
                DROP TABLE conversations_old;",
            )?;
        }
        let has_default_agent: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'default_agent_id')",
            [], |row| row.get(0),
        )?;
        if !has_default_agent {
            let had_agent: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'agent_id')",
                [], |row| row.get(0),
            )?;
            if had_agent {
                tx.execute_batch(
                    "ALTER TABLE conversations RENAME COLUMN agent_id TO default_agent_id;",
                )?;
            } else {
                tx.execute_batch("ALTER TABLE conversations ADD COLUMN default_agent_id INTEGER NOT NULL DEFAULT 1 REFERENCES agents(id);")?;
            }
        }

        // 旧版每段会话只有一个助手。在允许交接之前，用当时的助手标记每条历史记录。
        let attributed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('messages') WHERE name = 'agent_id')",
            [],
            |row| row.get(0),
        )?;
        if !attributed {
            tx.execute_batch("ALTER TABLE messages RENAME TO messages_before_attribution;")?;
            tx.execute_batch(CREATE_MESSAGES)?;
            tx.execute_batch(
                "INSERT INTO messages (id, conversation_id, position, payload, created_at, agent_id)
                 SELECT m.id, m.conversation_id, m.position, m.payload, m.created_at,
                     (SELECT default_agent_id FROM conversations WHERE id = m.conversation_id)
                 FROM messages_before_attribution m;
                 DROP TABLE messages_before_attribution;",
            )?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS conversations_agent_updated
             ON conversations(default_agent_id, updated_at DESC, id DESC);
             CREATE INDEX IF NOT EXISTS messages_agent_conversation ON messages(agent_id, conversation_id);",
        )?;
        if !tx.column_exists(None, "messages", "context_scope")? {
            tx.execute_batch("ALTER TABLE messages ADD COLUMN context_scope TEXT")?;
        }
        projects::init(&tx)?;
        conversations::init_child_history(&tx)?;
        session_records::init(&tx)?;
        tools::init(&tx)?;
        runs::init(&tx)?;
        assistance::init(&tx)?;
        recovery::init(&tx)?;
        graph::init(&tx)?;
        transcript::init(&tx)?;
        knowledge::init(&tx)?;
        jobs::init(&tx)?;
        deliveries::init(&tx)?;
        tasks::init(&tx)?;
        permissions::init(&tx)?;
        tx.commit()?;
        db.execute_batch("PRAGMA legacy_alter_table = OFF; PRAGMA foreign_keys = ON;")?;
        Ok(Self {
            connection: Arc::new(Mutex::new(db)),
            documents: None,
            memory_documents: false,
            default_workspace: None,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_connection(&self) -> MutexGuard<'_, Connection> {
        self.db()
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .expect("SQLite connection mutex poisoned")
    }
}
