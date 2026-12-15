//! Durable model exchanges. Never replay a side effect whose outcome is unknown.
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_checkpoints (
        run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
        scope TEXT NOT NULL, position INTEGER NOT NULL, exchange TEXT NOT NULL,
        boundary INTEGER NOT NULL, workflow TEXT);
        CREATE TABLE IF NOT EXISTS step_outputs (
        step_id INTEGER PRIMARY KEY REFERENCES run_steps(id) ON DELETE CASCADE,
        output TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS run_controls (
        run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
        pause INTEGER NOT NULL DEFAULT 0, extra INTEGER NOT NULL DEFAULT 0,
        feedback TEXT NOT NULL DEFAULT '[]');",
    )?;
    for name in ["created_ms", "started_ms", "finished_ms"] {
        if !db.column_exists(None, "run_steps", name)? {
            db.execute_batch(&format!("ALTER TABLE run_steps ADD COLUMN {name} INTEGER"))?;
        }
    }
    Ok(())
}

impl SqliteStore {
    pub(crate) fn open_checkpoint(
        &self,
        run: i64,
        scope: &str,
        position: i64,
        plan: &Option<crate::agent::Workflow>,
    ) -> Result<bool> {
        let db = self.db();
        db.execute("INSERT OR IGNORE INTO run_checkpoints(run_id,scope,position,exchange,boundary,workflow) VALUES(?,?,?,'[]',0,?)",
            params![run,scope,position,json!(plan)])?;
        db.query_row(
            "SELECT scope=? AND position=?,workflow FROM run_checkpoints WHERE run_id=?",
            params![scope, position, run],
            |r| {
                // 旧版检查声明也先经统一反序列化，禁止仅因字段表示改变拒绝恢复。
                let stored: Option<String> = r.get(1)?;
                let same_plan = serde_json::from_str::<Option<crate::agent::Workflow>>(
                    stored.as_deref().unwrap_or("null"),
                )
                .is_ok_and(|prior| &prior == plan);
                Ok(r.get::<_, bool>(0)? && same_plan)
            },
        )
    }

    pub(crate) fn checkpoint(&self, run: i64, messages: &[Value]) -> Result<()> {
        let body = serde_json::to_string(messages).unwrap();
        self.db().execute("UPDATE run_checkpoints SET exchange=?2, boundary=coalesce((SELECT max(id) FROM run_steps WHERE run_id=?1),0) WHERE run_id=?1",params![run,body])?;
        Ok(())
    }

    pub(crate) fn finish_tool(
        &self,
        step: i64,
        status: &str,
        detail: Option<&str>,
        output: &str,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("UPDATE run_steps SET status=?2,result=?3,finished_ms=unixepoch('subsec')*1000 WHERE id=?1", params![step,status,detail])?;
        tx.execute("INSERT INTO step_outputs(step_id,output)
            SELECT id,?2 FROM run_steps WHERE id=?1 AND run_id IN (SELECT run_id FROM run_checkpoints)",params![step,output])?;
        tx.commit()
    }

    pub(crate) fn restore_exchange(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let (mut items, after): (Value, i64) = db.query_row(
            "SELECT exchange,boundary FROM run_checkpoints WHERE run_id=?",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let messages = items.as_array_mut().unwrap();
        // An interruption in the middle of a batch can leave some calls unanswered.
        let mut outputs = vec![];
        for call in messages
            .iter()
            .rev()
            .take_while(|m| m["type"] != "function_call_output" && m["role"] != "user")
            .filter(|m| m["type"] == "function_call")
        {
            let id = call["call_id"].as_str().unwrap_or_default();
            let result:Option<String>=db.query_row("SELECT o.output FROM run_steps s JOIN step_outputs o ON s.id=o.step_id
                WHERE s.run_id=? AND s.id>? AND s.call_id=? AND s.name=? ORDER BY s.id DESC LIMIT 1",
                params![run,after,id,call["name"].as_str()],|r|r.get(0)).optional()?;
            let text = result.unwrap_or_else(|| {
                json!({"error":"操作因中断未执行，若仍需要请重新申请授权","not_executed":true})
                    .to_string()
            });
            outputs.push(json!({"type":"function_call_output","call_id":id,"output":text}));
        }
        messages.extend(outputs.into_iter().rev());
        Ok(std::mem::take(messages))
    }

    pub(crate) fn resume_payload(&self, chat: i64, run: i64) -> Result<Option<Value>> {
        let db = self.db();
        db.query_row("SELECT json_set(q.payload,'$.agent_id',r.agent_id,'$.workspace_id',r.workspace_id)
            FROM runs r JOIN run_requests q ON q.run_id=r.id
            WHERE r.conversation_id=? AND r.id=? AND r.status IN ('interrupted','failed','cancelled','paused')
            AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=r.id AND status='unknown')
            AND NOT EXISTS(SELECT 1 FROM run_checkpoints c WHERE c.run_id=r.id AND c.position!=(SELECT count(*) FROM messages WHERE conversation_id=r.conversation_id))",
            params![chat,run],|r|r.get(0)).optional()
    }

    pub(crate) fn requeue(
        &self,
        chat: i64,
        run: i64,
        bonus: usize,
        rework: Option<&super::Rework>,
    ) -> Result<bool> {
        if self.resume_payload(chat, run)?.is_none() {
            return Ok(false);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        if let Some(request) = rework
            && !super::graph::rework(&tx, run, request)?
        {
            return Ok(false);
        }
        tx.execute("INSERT INTO run_controls(run_id,extra) VALUES(?,?) ON CONFLICT(run_id) DO UPDATE SET pause=0,extra=extra+excluded.extra",params![run,bonus as i64])?;
        let changed=tx.execute("UPDATE runs SET status='queued',error=NULL WHERE id=? AND conversation_id=? AND status IN ('interrupted','failed','cancelled','paused')",params![run,chat])?;
        if changed != 1 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn budget(&self, run: i64) -> Result<(usize, usize)> {
        self.db().query_row("SELECT coalesce((SELECT extra FROM run_controls WHERE run_id=?1),0),
            (SELECT count(*) FROM run_steps WHERE run_id=?1 AND (kind='model' OR name='plan_tasks') AND status='completed')",[run],|r|Ok((r.get::<_,u32>(0)? as usize,r.get::<_,u32>(1)? as usize)))
    }
    pub(crate) fn pause(&self, chat: i64, run: i64) -> Result<bool> {
        Ok(self.db().execute("INSERT INTO run_controls(run_id,pause) SELECT id,1 FROM runs WHERE id=? AND conversation_id=? AND status='running' ON CONFLICT(run_id) DO UPDATE SET pause=1",params![run,chat])?==1)
    }
    pub(crate) fn paused(&self, run: i64) -> Result<bool> {
        self.db().query_row(
            "SELECT EXISTS(SELECT 1 FROM run_controls WHERE run_id=? AND pause=1)",
            [run],
            |r| r.get(0),
        )
    }
}
