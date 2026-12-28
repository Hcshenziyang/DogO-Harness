//! v0 为首次引入版本号前的库。每次升级在同一事务内提交结构、回填和版本号。
use super::{
    agents, assistance, conversations, deliveries, graph, jobs, knowledge, permissions, projects,
    recovery, runs, search, session_records, tasks, tools, transcript,
};
use crate::agent::DEFAULT_AGENT_ID;
use rusqlite::{Connection, Result, Transaction, params};

pub(super) const VERSION: i64 = 3;

pub(super) fn version(db: &Connection) -> Result<i64> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=VERSION).contains(&version) {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA),
            Some(format!(
                "不支持数据库版本 {version}，当前支持至 v{VERSION}，请先更新 DogO"
            )),
        ));
    }
    Ok(version)
}

pub(super) fn apply(db: &mut Connection, default_model: &str) -> Result<()> {
    let old = version(db)?;
    if old == 0 {
        // 重建旧表时让 messages 的外键继续指向正式表名。
        db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA legacy_alter_table=ON;")?;
    }
    let tx = db.transaction()?;
    if old == 0 {
        baseline(&tx, default_model)?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    upgrade(&tx, old)?;
    // 这些操作每次启动都要做，不能因跳过一次性迁移而漏掉崩溃恢复。
    graph::recover(&tx)?;
    transcript::archive_missing(&tx)?;
    tx.commit()?;
    db.execute_batch("PRAGMA legacy_alter_table=OFF; PRAGMA foreign_keys=ON;")
}

/// 普通升级和已校验的备份副本使用同一套增量迁移。旧原图不重编码。
pub(super) fn upgrade(tx: &Transaction<'_>, old: i64) -> Result<()> {
    if old < 2 {
        search::install(tx)?;
        tx.pragma_update(None, "user_version", 2)?;
    }
    if old < 3 {
        tx.execute_batch("ALTER TABLE conversation_images ADD COLUMN preview BLOB;")?;
        tx.pragma_update(None, "user_version", 3)?;
    }
    if old < VERSION && tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
            Some("数据库升级时发现失效的外键，已回滚".into()),
        ));
    }
    Ok(())
}

const CREATE_MESSAGES: &str = "CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    agent_id INTEGER NOT NULL REFERENCES agents(id),
    position INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (conversation_id, position)
);";

fn baseline(tx: &Transaction<'_>, default_model: &str) -> Result<()> {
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
        tx.execute_batch("ALTER TABLE agents ADD COLUMN preferences TEXT NOT NULL DEFAULT '{}';")?;
    }
    agents::init(tx)?;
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
    projects::init(tx)?;
    conversations::init_child_history(tx)?;
    session_records::init(tx)?;
    tools::init(tx)?;
    runs::init(tx)?;
    assistance::init(tx)?;
    recovery::init(tx)?;
    graph::init(tx)?;
    transcript::init(tx)?;
    knowledge::init(tx)?;
    jobs::init(tx)?;
    deliveries::init(tx)?;
    tasks::init(tx)?;
    permissions::init(tx)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unversioned() -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        baseline(&tx, "original")?;
        tx.execute_batch("INSERT INTO conversations(id,title) VALUES(1,'保留');")?;
        tx.commit()?;
        Ok(db)
    }

    #[test]
    fn backfill_and_reopen_keep_public_parts_and_recover_running_nodes() -> Result<()> {
        let mut db = unversioned()?;
        for (i, message) in [
            json!({"role":"user","content":"保留 Alpha"}),
            json!({"role":"assistant","content":[{"type":"output_text","text":"正文"},
                {"type":"refusal","refusal":"拒答"},{"type":"reasoning","text":"不可见"}]}),
            json!({"role":"assistant","type":"reasoning","content":"私密"}),
            json!({"type":"function_call_output","role":"assistant","content":"工具内部结果"}),
            json!({"role":"tool","content":"工具"}),
            json!({"role":"system","content":"系统指令"}),
            json!({"role":"user","content":[{"type":"input_image","text":"图片"}]}),
        ]
        .iter()
        .enumerate()
        {
            db.execute(
                "INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(1,1,?,?)",
                params![i as i64, message],
            )?;
        }
        apply(&mut db, "changed")?;
        assert_eq!(version(&db)?, VERSION);
        db.execute_batch(
            "INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(1,1,1,'q','failed');
          INSERT INTO task_nodes(run_id,ordinal,stage,status) VALUES(1,0,'{}','running');
          INSERT INTO node_attempts(run_id,ordinal,attempt,status) VALUES(1,0,1,'running')",
        )?;
        apply(&mut db, "changed")?;
        let bodies = db
            .prepare("SELECT body FROM message_search ORDER BY message_id,part")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(bodies, ["保留 alpha", "正文", "拒答"]);
        for table in ["task_nodes", "node_attempts"] {
            assert_eq!(
                db.query_row(&format!("SELECT status FROM {table}"), [], |r| r
                    .get::<_, String>(0))?,
                "interrupted"
            );
        }
        assert_eq!(
            db.query_row("SELECT model FROM agents WHERE id=1", [], |r| r
                .get::<_, String>(0))?,
            "original"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM run_failures", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))?);
        Ok(())
    }

    #[test]
    fn failed_upgrade_rolls_back_and_future_versions_are_untouched() -> Result<()> {
        let mut db = unversioned()?;
        db.execute_batch("CREATE VIEW visible_message_parts AS SELECT 1")?;
        assert!(apply(&mut db, "test").is_err());
        assert_eq!(version(&db)?, 0);
        assert!(!db.table_exists(None, "message_search")?);
        db.execute_batch("DROP VIEW visible_message_parts; PRAGMA user_version=1;")?;
        apply(&mut db, "test")?;
        db.pragma_update(None, "user_version", VERSION + 1)?;
        assert!(
            apply(&mut db, "test")
                .unwrap_err()
                .to_string()
                .contains("版本")
        );
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            VERSION + 1
        );
        assert_eq!(
            db.query_row("SELECT title FROM conversations WHERE id=1", [], |r| r
                .get::<_, String>(
                0
            ))?,
            "保留"
        );
        Ok(())
    }
}
