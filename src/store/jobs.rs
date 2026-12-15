//! Persistent schedules. A tick's idempotency key survives a crash between admission and rescheduling.
use super::SqliteStore;
use rusqlite::{Connection, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS schedules(
        id INTEGER PRIMARY KEY AUTOINCREMENT,chat INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        spec TEXT NOT NULL,due INTEGER NOT NULL,signature TEXT,last_run INTEGER,error TEXT,generation INTEGER NOT NULL DEFAULT 1);
        CREATE INDEX IF NOT EXISTS due_jobs ON schedules(due);
        CREATE TABLE IF NOT EXISTS allocation(project INTEGER PRIMARY KEY,slots INTEGER NOT NULL,priority INTEGER NOT NULL);")
}

pub(crate) struct Schedule {
    pub id: i64,
    pub chat: i64,
    pub spec: Value,
    pub signature: Option<String>,
    pub generation: i64,
}

impl SqliteStore {
    pub(crate) fn timeline_version(&self, chat: i64) -> Result<i64> {
        self.db().query_row("SELECT coalesce((SELECT max(id) FROM runs WHERE conversation_id=c.id AND status IN ('succeeded','failed','interrupted','cancelled','paused')),0) FROM conversations c WHERE c.id=?",[chat],|r|r.get(0))
    }
    pub(crate) fn schedule(
        &self,
        chat: i64,
        spec: Value,
        due: i64,
        signature: Option<String>,
    ) -> Result<i64> {
        self.db().query_row(
            "INSERT INTO schedules(chat,spec,due,signature) VALUES(?,?,?,?) RETURNING id",
            params![chat, spec, due, signature],
            |r| r.get(0),
        )
    }
    pub(crate) fn unschedule(&self, id: i64) -> Result<bool> {
        Ok(self
            .db()
            .execute("DELETE FROM schedules WHERE id=?", [id])?
            == 1)
    }
    pub(crate) fn due_jobs(&self) -> Result<Vec<Schedule>> {
        self.db().prepare("SELECT id,chat,spec,due,signature,generation FROM schedules s
            WHERE due>0 AND due<=unixepoch() AND NOT EXISTS (SELECT 1 FROM runs WHERE conversation_id=s.chat AND status IN ('running','queued','stopping'))
            ORDER BY due,id LIMIT 64")?.query_map([],|r|Ok(Schedule{id:r.get(0)?,chat:r.get(1)?,spec:r.get(2)?,signature:r.get(4)?,generation:r.get(5)?}))?.collect()
    }
    pub(crate) fn advance(
        &self,
        j: &Schedule,
        delay: i64,
        new: Option<&str>,
        run: Option<i64>,
        error: Option<&str>,
    ) -> Result<()> {
        self.db().execute("UPDATE schedules SET due=CASE WHEN ?=0 THEN 0 ELSE unixepoch()+? END,signature=coalesce(?,signature),
            last_run=coalesce(?,last_run),error=?,generation=generation+? WHERE id=? AND generation=?",
            params![delay,delay,new,run,error,i64::from(run.is_some()),j.id,j.generation])?;
        Ok(())
    }
    pub(crate) fn allocate(&self, project: i64, slots: usize, priority: u8) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO allocation(project,slots,priority) VALUES(?,?,?)",
            params![project, slots as i64, priority],
        )?;
        Ok(())
    }
    pub(crate) fn allocations(&self) -> Result<Vec<(i64, usize, u8)>> {
        self.db()
            .prepare("SELECT project,slots,priority FROM allocation")?
            .query_map([], |r| {
                Ok((r.get(0)?, r.get::<_, u32>(1)? as usize, r.get(2)?))
            })?
            .collect()
    }
    pub(crate) fn dashboard(
        &self,
        before: Option<i64>,
        status: Option<&str>,
        project: Option<i64>,
        chat: Option<i64>,
    ) -> Result<Value> {
        let db = self.db();
        let jobs:Vec<Value>=db.prepare("SELECT id,chat,spec,due,last_run,error FROM schedules WHERE (?1 IS NULL OR chat=?1) ORDER BY id DESC")?.query_map([chat],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"chat":r.get::<_,i64>(1)?,"spec":r.get::<_,Value>(2)?,"due":r.get::<_,i64>(3)?,
            "last_run":r.get::<_,Option<i64>>(4)?,"error":r.get::<_,Option<String>>(5)?
        })))?.collect::<Result<_>>()?;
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
        Ok(json!({"runs":runs,"jobs":jobs}))
    }
}
