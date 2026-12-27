//! 会话所属的插件记录。存储层只维护归属、版本和级联删除，不解释插件内容。
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_records (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            source TEXT NOT NULL, record_key TEXT NOT NULL, title TEXT NOT NULL,
            body TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
            modified INTEGER NOT NULL, UNIQUE(source, record_key)
        );
        CREATE INDEX IF NOT EXISTS session_records_recent
            ON session_records(conversation_id, source, modified DESC, id DESC);",
    )
}

pub struct SessionRecord {
    pub id: i64,
    pub revision: i64,
    pub body: String,
}

impl SqliteStore {
    pub fn session_records(&self, chat: i64, source: &str) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query = db.prepare(
            "SELECT record_key, title, modified FROM session_records
             WHERE conversation_id=?1 AND source=?2 ORDER BY modified DESC, id DESC",
        )?;
        query.query_map(params![chat, source], |row| {
            Ok(json!({"id":row.get::<_,String>(0)?, "title":row.get::<_,String>(1)?, "modified":row.get::<_,i64>(2)?}))
        })?.collect()
    }

    pub fn session_record(
        &self,
        chat: i64,
        source: &str,
        key: &str,
    ) -> Result<Option<SessionRecord>> {
        self.db()
            .query_row(
                "SELECT id, revision, body FROM session_records
             WHERE conversation_id=?1 AND source=?2 AND record_key=?3",
                params![chat, source, key],
                |row| {
                    Ok(SessionRecord {
                        id: row.get(0)?,
                        revision: row.get(1)?,
                        body: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    /// 版本为零只允许新建。两个窗口并发编辑时旧快照不可覆盖新稿。
    pub fn save_session_record(
        &self,
        chat: i64,
        source: &str,
        key: &str,
        title: &str,
        body: &str,
        revision: i64,
    ) -> Result<Option<i64>> {
        let db = self.db();
        let modified = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        if revision == 0 {
            db.query_row(
                "INSERT INTO session_records(conversation_id,source,record_key,title,body,modified)
                 SELECT id,?2,?3,?4,?5,?6 FROM conversations
                 WHERE id=?1 AND parent_conversation_id IS NULL AND archived=0
                 ON CONFLICT(source,record_key) DO NOTHING RETURNING revision",
                params![chat, source, key, title, body, modified],
                |r| r.get(0),
            )
            .optional()
        } else {
            db.query_row(
                "UPDATE session_records SET title=?4,body=?5,modified=?6,revision=revision+1
                 WHERE conversation_id=?1 AND source=?2 AND record_key=?3 AND revision=?7
                 AND EXISTS(SELECT 1 FROM conversations WHERE id=?1 AND parent_conversation_id IS NULL AND archived=0)
                 RETURNING revision",
                params![chat,source,key,title,body,modified,revision], |r| r.get(0),
            ).optional()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::DEFAULT_AGENT_ID;
    use std::path::Path;

    #[test]
    fn session_records_follow_their_chat_and_reject_stale_updates() {
        let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
        let a = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let b = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let save = |id, rev| {
            store
                .save_session_record(id, "example", "one", "讨论", "{}", rev)
                .unwrap()
        };
        assert_eq!(save(a, 0), Some(1));
        assert_eq!(save(a, 0), None);
        assert_eq!(save(b, 1), None);
        assert_eq!(save(b, 0), None);
        assert!(store.session_record(b, "example", "one").unwrap().is_none());
        assert!(store.session_records(a, "other").unwrap().is_empty());
        assert_eq!(save(a, 1), Some(2));
        assert_eq!(save(a, 1), None);
        store.organize_chat(a, None, None, Some(true)).unwrap();
        assert_eq!(save(a, 2), None);
        assert_eq!(store.session_records(a, "example").unwrap().len(), 1);
        store.delete(a).unwrap();
        assert!(store.session_records(a, "example").unwrap().is_empty());
        assert_eq!(save(a, 0), None);
    }
}
