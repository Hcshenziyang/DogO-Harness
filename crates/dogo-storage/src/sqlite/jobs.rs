//! 运行总览。自动触发计划由触发器单独管理。
use super::SqliteStore;
use rusqlite::{Result, params};
use serde_json::{Value, json};

impl SqliteStore {
    pub fn dashboard(
        &self,
        before: Option<i64>,
        status: Option<&str>,
        project: Option<i64>,
        chat: Option<i64>,
    ) -> Result<Value> {
        let db = self.db();
        let runs:Vec<Value>=db.prepare("SELECT r.id,r.status,r.conversation_id,coalesce(c.title,substr(r.input,1,48)),
            c.default_agent_id,c.project_id,r.agent_id,substr(r.input,1,240),r.error,r.created_at,
            (SELECT count(*) FROM run_steps WHERE run_id=r.id AND status='awaiting_approval')
            FROM runs r JOIN conversations c ON c.id=r.conversation_id
            WHERE (?1 IS NULL OR r.id<?1) AND (?2 IS NULL OR r.status=?2) AND (?3 IS NULL OR c.project_id=?3)
            AND (?4 IS NULL OR r.conversation_id=?4)
            ORDER BY r.id DESC LIMIT 60")?.query_map(params![before,status,project,chat],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"status":r.get::<_,String>(1)?,"chat":{"id":r.get::<_,i64>(2)?,"title":r.get::<_,String>(3)?,
            "default_agent_id":r.get::<_,i64>(4)?,"project_id":r.get::<_,Option<i64>>(5)?},
            "agent":r.get::<_,i64>(6)?,"message":r.get::<_,String>(7)?,"error":r.get::<_,Option<String>>(8)?,
            "created":r.get::<_,String>(9)?,"pending":r.get::<_,i64>(10)?>0
        })))?.collect::<Result<_>>()?;
        Ok(json!({"runs":runs}))
    }
}
