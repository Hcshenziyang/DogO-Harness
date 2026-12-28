//! Durable model exchanges. Never replay a side effect whose outcome is unknown.
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

/// 只还原检查点和最后一批调用的持久化事实。缺失回执的提示由宿主生成。
#[derive(Default)]
pub struct RecoveredExchange {
    pub messages: Vec<Value>,
    pub outputs: Vec<(String, RecoveredOutput)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecoveredOutput {
    Recorded(String),
    NotExecuted,
    Interrupted,
    Unknown,
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_checkpoints (
        run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
        scope TEXT NOT NULL, position INTEGER NOT NULL, exchange TEXT NOT NULL,
        boundary INTEGER NOT NULL, workflow TEXT);
        CREATE TABLE IF NOT EXISTS run_steering (
        run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL, request_id TEXT, message TEXT NOT NULL,
        PRIMARY KEY(run_id,ordinal), UNIQUE(run_id,request_id));
        CREATE TABLE IF NOT EXISTS step_outputs (
        step_id INTEGER PRIMARY KEY REFERENCES run_steps(id) ON DELETE CASCADE,
        output TEXT NOT NULL);",
    )?;
    if !db.column_exists(None, "run_steering", "images")? {
        db.execute_batch("ALTER TABLE run_steering ADD COLUMN images TEXT NOT NULL DEFAULT '[]'")?;
    }
    // 标识主动停止的记录，供模型历史、界面展示和原任务的断点恢复分别处理。
    if !db.column_exists(None, "messages", "stopped_run")? {
        db.execute_batch("ALTER TABLE messages ADD COLUMN stopped_run INTEGER REFERENCES runs(id) ON DELETE CASCADE")?;
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS stopped_messages ON messages(stopped_run) WHERE stopped_run IS NOT NULL")?;
    for name in ["created_ms", "started_ms", "finished_ms"] {
        if !db.column_exists(None, "run_steps", name)? {
            db.execute_batch(&format!("ALTER TABLE run_steps ADD COLUMN {name} INTEGER"))?;
        }
    }
    Ok(())
}

impl SqliteStore {
    pub fn steering(&self, run: i64) -> Result<Vec<(String, Vec<String>)>> {
        self.db()
            .prepare("SELECT message,images FROM run_steering WHERE run_id=? ORDER BY ordinal")?
            .query_map([run], |r| {
                Ok((
                    r.get(0)?,
                    serde_json::from_value(r.get(1)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                ))
            })?
            .collect()
    }
    pub fn steering_request(
        &self,
        chat: i64,
        run: i64,
        key: &str,
    ) -> Result<Option<(String, Value, Option<Value>)>> {
        self.db()
            .query_row(
                "SELECT s.message,s.images,g.invitation FROM run_steering s JOIN runs r ON r.id=s.run_id
                 LEFT JOIN assistance_groups g ON g.run_id=s.run_id AND g.ordinal=s.ordinal
                 WHERE r.conversation_id=?1 AND s.run_id=?2 AND s.request_id=?3
                 UNION ALL SELECT g.supplement,'[]',g.invitation FROM assistance_groups g JOIN runs r ON r.id=g.run_id
                 WHERE r.conversation_id=?1 AND g.run_id=?2 AND g.request_id=?3 AND g.ordinal IS NULL",
                params![chat, run, key],
                |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?)),
            )
            .optional()
    }

    pub fn append_steering(
        &self,
        run: i64,
        ordinal: usize,
        key: Option<&str>,
        message: &str,
        images: &[super::ImageAttachment],
        assistance: Option<&Value>,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for image in images {
            tx.execute(
                "INSERT OR IGNORE INTO conversation_images(conversation_id,digest,body,preview)
                SELECT conversation_id,?1,?2,?3 FROM runs WHERE id=?4",
                params![image.digest, image.body, image.preview, run],
            )?;
        }
        let ids: Vec<_> = images.iter().map(|i| &i.digest).collect();
        tx.execute(
            "INSERT INTO run_steering(run_id,ordinal,request_id,message,images) VALUES(?,?,?,?,?)",
            params![run, ordinal as i64, key, message, json!(ids)],
        )?;
        if let Some(group) = assistance {
            super::assistance::insert(&tx, run, Some(ordinal), None, None, group)?;
        }
        tx.commit()
    }

    pub fn open_checkpoint(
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

    pub fn checkpoint(&self, run: i64, messages: &[Value]) -> Result<()> {
        let body = serde_json::to_string(messages)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        self.db().query_row(
            "UPDATE run_checkpoints SET exchange=?2,
                boundary=coalesce((SELECT max(id) FROM run_steps WHERE run_id=?1),0)
             WHERE run_id=?1 RETURNING run_id",
            params![run, body],
            |_| Ok(()),
        )
    }

    pub fn finish_tool(
        &self,
        step: i64,
        status: &str,
        detail: Option<&str>,
        output: &str,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.query_row(
            "UPDATE run_steps SET status=?2,result=?3,finished_ms=unixepoch('subsec')*1000
             WHERE id=?1 RETURNING id",
            params![step, status, detail],
            |_| Ok(()),
        )?;
        tx.execute("INSERT INTO step_outputs(step_id,output)
            SELECT id,?2 FROM run_steps WHERE id=?1 AND run_id IN (SELECT run_id FROM run_checkpoints)",params![step,output])?;
        tx.commit()
    }

    /// 停止后说“继续”会新建任务。用同一会话的持久化记录识别重试，不依赖模型生成的调用 ID。
    /// 只有人工确认后成功的写入才能解除保护，避免并发子任务的自动成功覆盖未知结果。
    pub fn has_unknown_tool(&self, run: i64, name: &str, argument_digest: &[u8]) -> Result<bool> {
        self.db().query_row(
            "SELECT coalesce((
                SELECT s.status='unknown' FROM run_steps s JOIN runs r ON r.id=s.run_id
                WHERE r.conversation_id=(SELECT conversation_id FROM runs WHERE id=?1)
                  AND s.kind='tool' AND s.name=?2 AND s.argument_digest=?3
                  AND (s.status='unknown' OR
                       (s.status='completed' AND json_extract(s.detail,'$.approval')='manual'))
                ORDER BY s.id DESC LIMIT 1
            ),0)",
            params![run, name, argument_digest],
            |row| row.get(0),
        )
    }

    pub fn restore_exchange(&self, run: i64) -> Result<RecoveredExchange> {
        self.read_exchange(run, None)?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)
    }

    /// 普通追问只读取相同模型、服务和工作目录的调用记录。首字前停止可能尚无断点。
    pub fn stopped_exchange(&self, run: i64, scope: &str) -> Result<RecoveredExchange> {
        Ok(self.read_exchange(run, Some(scope))?.unwrap_or_default())
    }

    fn read_exchange(&self, run: i64, scope: Option<&str>) -> Result<Option<RecoveredExchange>> {
        let db = self.db();
        let Some((mut items, after)): Option<(Value, i64)> = db.query_row(
            "SELECT exchange,boundary FROM run_checkpoints WHERE run_id=?1 AND (?2 IS NULL OR scope=?2)",
            params![run, scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()? else {
            return Ok(None);
        };
        let messages = items.as_array_mut().ok_or(rusqlite::Error::InvalidQuery)?;
        // An interruption in the middle of a batch can leave some calls unanswered.
        let mut outputs = vec![];
        for call in messages
            .iter()
            .rev()
            .take_while(|m| m["type"] != "function_call_output" && m["role"] != "user")
            .filter(|m| m["type"] == "function_call")
        {
            let id = call["call_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or(rusqlite::Error::InvalidQuery)?;
            let step: Option<(String, Option<String>)> = db.query_row(
                "SELECT s.status,o.output FROM run_steps s LEFT JOIN step_outputs o ON s.id=o.step_id
                 WHERE s.run_id=? AND s.id>? AND s.call_id=? AND s.name=? AND s.worker_step IS NULL
                 ORDER BY s.id DESC LIMIT 1",
                params![run,after,id,call["name"].as_str()], |r| Ok((r.get(0)?,r.get(1)?))
            ).optional()?;
            // 审批前取消与已发出但没有结果必须区分，后者不能告诉模型可以安全重试。
            let output = match step {
                Some((_, Some(output))) => RecoveredOutput::Recorded(output),
                None => RecoveredOutput::NotExecuted,
                Some((status, None))
                    if status == "not_executed" || status == "awaiting_approval" =>
                {
                    RecoveredOutput::NotExecuted
                }
                Some((status, None)) if status == "interrupted" => RecoveredOutput::Interrupted,
                _ => RecoveredOutput::Unknown,
            };
            outputs.push((id.to_owned(), output));
        }
        outputs.reverse();
        Ok(Some(RecoveredExchange {
            messages: std::mem::take(messages),
            outputs,
        }))
    }

    pub fn resume_payload(&self, chat: i64, run: i64) -> Result<Option<Value>> {
        let db = self.db();
        db.query_row("SELECT json_set(q.payload,'$.agent_id',r.agent_id,'$.workspace_id',r.workspace_id)
            FROM runs r JOIN run_requests q ON q.run_id=r.id
            WHERE r.conversation_id=? AND r.id=? AND NOT r.detached AND r.status IN ('interrupted','failed','cancelled','paused')
            AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=r.id AND status='unknown')
            AND NOT EXISTS(SELECT 1 FROM run_checkpoints c WHERE c.run_id=r.id AND c.position!=(SELECT count(*) FROM messages WHERE conversation_id=r.conversation_id AND stopped_run IS NOT r.id))",
            params![chat,run],|r|r.get(0)).optional()
    }

    pub fn requeue(&self, chat: i64, run: i64, rework: Option<&super::Rework>) -> Result<bool> {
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
        let changed = tx.execute(
            "UPDATE runs SET status='queued',error=NULL,pause_requested=0
             WHERE id=? AND conversation_id=? AND status IN ('interrupted','failed','cancelled','paused')",
            params![run, chat],
        )?;
        if changed != 1 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn pause(&self, chat: i64, run: i64) -> Result<bool> {
        Ok(self.db().execute(
            "UPDATE runs SET pause_requested=1 WHERE id=? AND conversation_id=? AND status='running'",
            params![run, chat],
        )? == 1)
    }

    pub fn paused(&self, run: i64) -> Result<bool> {
        self.db().query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=? AND pause_requested=1)",
            [run],
            |r| r.get(0),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::{StepKind, StepStart};
    use std::path::Path;

    #[test]
    fn missing_required_records_fail_the_write() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        assert!(matches!(
            store.checkpoint(1, &[]),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        assert!(matches!(
            store.finish_tool(1, "completed", None, ""),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        assert!(matches!(
            store.update_step(1, "completed", None),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        Ok(())
    }

    #[test]
    fn interrupted_tools_are_paired_and_unknown_effects_require_confirmation() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
        let record = |run, kind, name, argument_digest: &[u8]| {
            store.record_step(StepStart {
                run,
                agent: 1,
                kind,
                name,
                call_id: Some(name),
                detail: None,
                worker: None,
                argument_digest: Some(argument_digest),
            })
        };
        store.open_checkpoint(run, "test", 0, &None)?;
        let calls = ["write", "read", "waiting", "skipped"].map(
            |name| json!({"type":"function_call","call_id":name,"name":name,"arguments":"{}"}),
        );
        store.checkpoint(run, &calls)?;
        record(run, StepKind::Tool, "write", b"a")?;
        record(run, StepKind::Tool, "read", b"a")?;
        record(run, StepKind::Approval, "waiting", b"a")?;
        store.set_run_status(run, "cancelled", None, &["read"])?;
        let history = store.restore_exchange(run)?;
        assert_eq!(history.messages, calls);
        assert_eq!(
            history.outputs,
            vec![
                ("write".into(), RecoveredOutput::Unknown),
                ("read".into(), RecoveredOutput::Interrupted),
                ("waiting".into(), RecoveredOutput::NotExecuted),
                ("skipped".into(), RecoveredOutput::NotExecuted),
            ]
        );
        assert!(store.resume_payload(chat, run)?.is_none());
        assert!(store.has_unknown_tool(run, "write", b"a")?);
        assert!(!store.has_unknown_tool(run, "read", b"a")?);
        let other = store.create_run(store.create(1, None)?.id, 1, None, "other", &json!({}))?;
        assert!(!store.has_unknown_tool(other, "write", b"a")?);
        let next = store.create_run(chat, 1, None, "continue", &json!({}))?;
        assert!(!store.has_unknown_tool(next, "write", b"b")?);
        let other_write = record(next, StepKind::Tool, "write", b"b")?;
        store.finish_tool(other_write, "completed", None, "")?;
        // 另一子任务在断线前已经发出了相同写入，随后自动成功，也不能视为用户确认。
        for status in ["not_executed", "failed", "completed"] {
            assert!(store.has_unknown_tool(next, "write", b"a")?);
            let step = record(next, StepKind::Tool, "write", b"a")?;
            store.finish_tool(step, status, None, "")?;
        }
        assert!(store.has_unknown_tool(next, "write", b"a")?);
        let retry = record(next, StepKind::Approval, "write", b"a")?;
        store.start_approved_tool(retry, false, "once", None)?;
        store.finish_tool(retry, "completed", None, "")?;
        assert!(!store.has_unknown_tool(next, "write", b"a")?);
        Ok(())
    }

    #[test]
    fn resuming_clears_pause_and_keeps_usage_across_attempts() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
        let record = |tokens: u64| {
            let step = store.record_step(StepStart {
                run,
                agent: 1,
                kind: StepKind::Model,
                name: "test",
                call_id: None,
                detail: None,
                worker: None,
                argument_digest: None,
            })?;
            store.add_usage(
                step,
                "local",
                "test",
                &json!({"tokens":tokens,"estimated":0,"usd":0.25}),
            )?;
            store.update_step(step, "completed", None)
        };
        assert!(!store.pause(chat, run)?);
        store.set_run_status(run, "running", None, &[])?;
        record(9_000)?;
        assert!(store.pause(chat, run)?);
        assert!(store.paused(run)?);
        store.set_run_status(run, "paused", None, &[])?;
        assert!(store.requeue(chat, run, None)?);
        assert!(!store.paused(run)?);
        store.set_run_status(run, "running", None, &[])?;
        record(5_000)?;
        store.set_run_status(run, "succeeded", None, &[])?;
        let usage = store.usage()?;
        assert_eq!(usage["usage"][0]["requests"], 2);
        assert_eq!(usage["usage"][0]["tokens"], 14_000);
        assert_eq!(usage["usage"][0]["usd"], 0.5);
        Ok(())
    }
}
