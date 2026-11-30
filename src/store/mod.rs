//! 共享的 SQLite 连接。各类记录的读写分别在对应的子模块中实现。
mod agents;
mod conversations;
mod tools;

use crate::agent::DEFAULT_AGENT_ID;
pub(crate) use conversations::SaveCheckpoint;
use rusqlite::{Connection, Result, params};
use std::{
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

#[derive(Clone)]
pub(crate) struct SqliteStore {
    connection: Arc<Mutex<Connection>>,
}

impl SqliteStore {
    /// 打开本地数据库并初始化会话表、消息表及其外键约束。
    pub(crate) fn open(path: &Path, default_model: &str) -> Result<Self> {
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
                revision INTEGER NOT NULL DEFAULT 1
            );",
        )?;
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
                agent_id INTEGER NOT NULL DEFAULT 1 REFERENCES agents(id),
                title TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
            );
            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY,
                conversation_id INTEGER NOT NULL REFERENCES conversations(id),
                position INTEGER NOT NULL,
                payload TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                UNIQUE (conversation_id, position)
            );
        ",
        )?;
        if old_schema {
            tx.execute_batch(
                "INSERT INTO conversations (id, title, created_at, updated_at)
                SELECT id, CASE WHEN title = '新对话' AND NOT EXISTS
                    (SELECT 1 FROM messages WHERE conversation_id = c.id) THEN NULL ELSE title END,
                    created_at, updated_at FROM conversations_old c;
                DROP TABLE conversations_old;",
            )?;
        }
        // 已经使用 AUTOINCREMENT 的旧库直接加列，保留历史 ID 和 sqlite_sequence 高水位。
        let has_agent_id: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'agent_id')",
            [],
            |row| row.get(0),
        )?;
        if !has_agent_id {
            tx.execute_batch(
                "ALTER TABLE conversations ADD COLUMN agent_id INTEGER NOT NULL DEFAULT 1 REFERENCES agents(id);",
            )?;
        }
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS conversations_agent_updated
             ON conversations(agent_id, updated_at DESC, id DESC);",
        )?;
        tools::init(&tx)?;
        tx.commit()?;
        db.execute_batch("PRAGMA legacy_alter_table = OFF; PRAGMA foreign_keys = ON;")?;
        Ok(Self {
            connection: Arc::new(Mutex::new(db)),
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .expect("SQLite connection mutex poisoned")
    }
}
