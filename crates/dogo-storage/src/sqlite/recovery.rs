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
        boundary INTEGER NOT NULL);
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
    ) -> Result<Option<(String, Value)>> {
        self.db()
            .query_row(
                "SELECT s.message,s.images FROM run_steering s JOIN runs r ON r.id=s.run_id
                 WHERE r.conversation_id=?1 AND s.run_id=?2 AND s.request_id=?3",
                params![chat, run, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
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
        // 直接引导只覆盖尚未分派的讨论。已独立分派的工作和待汇总的结果仍属于原讨论，
        // 不能因主线改口被撤销。与登记执行者在同一连接上串行，先受理的一方决定归属。
        tx.execute(
            "UPDATE run_discussions AS d SET superseded=1
             WHERE d.run_id=? AND d.status='pending' AND NOT d.superseded
               AND NOT EXISTS(SELECT 1 FROM discussion_agents a
                   WHERE a.run_id=d.run_id AND a.discussion_id=d.id)",
            [run],
        )?;
        tx.execute(
            "INSERT INTO run_steering(run_id,ordinal,request_id,message,images) VALUES(?,?,?,?,?)",
            params![run, ordinal as i64, key, message, json!(ids)],
        )?;
        tx.commit()
    }

    pub fn open_checkpoint(&self, run: i64, scope: &str, position: i64) -> Result<bool> {
        let db = self.db();
        db.execute(
            "INSERT OR IGNORE INTO run_checkpoints(run_id,scope,position,exchange,boundary)
             VALUES(?,?,?,'[]',0)",
            params![run, scope, position],
        )?;
        db.query_row(
            "SELECT scope=? AND position=? FROM run_checkpoints WHERE run_id=?",
            params![scope, position, run],
            |r| r.get(0),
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

    /// 仅通过持久化步骤判定协调模式。策略开关、备份后缺少的调度状态都不能改变旧断点的归属。
    pub fn coordinated_run(&self, run: i64) -> Result<bool> {
        super::transcript::coordinated(&self.db(), run)
    }

    /// 普通追问只读取传统模式同范围的调用记录。新调度模式的私有断点仅在原运行恢复时加载。
    pub fn stopped_exchange(&self, run: i64, scope: &str) -> Result<RecoveredExchange> {
        if self.coordinated_run(run)? {
            return Ok(RecoveredExchange::default());
        }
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

    /// 用户修改的是当前运行的恢复权限。保留提交原文，供 request_id 重放时校验。
    pub fn update_run_permission(&self, chat: i64, run: i64, mode: &str) -> Result<bool> {
        self.apply_live_permissions(&[(chat, run, mode)], Some(run))
    }

    /// 同一批降权应随断点一起生效，取消排队或进程退出后再恢复也不回到提交时的权限。
    /// 用户直接切换的目标必须仍在运行。其余项可以在排队中或已取得执行名额。
    pub fn apply_live_permissions(
        &self,
        changes: &[(i64, i64, &str)],
        running: Option<i64>,
    ) -> Result<bool> {
        if running.is_some_and(|id| !changes.iter().any(|&(_, run, _)| id == run)) {
            return Ok(false);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        {
            let mut update = tx.prepare(
                "UPDATE run_requests SET resume_mode=?3 WHERE conversation_id=?1 AND run_id=?2
                 AND EXISTS(SELECT 1 FROM runs WHERE id=?2 AND conversation_id=?1 AND NOT detached
                    AND (status='running' OR (status='queued' AND ?4)))",
            )?;
            for &(chat, run, mode) in changes {
                if update.execute(params![chat, run, mode, running != Some(run)])? != 1 {
                    return Ok(false);
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn resume_payload(&self, chat: i64, run: i64) -> Result<Option<Value>> {
        let db = self.db();
        db.query_row("SELECT json_set(CASE WHEN q.resume_mode IS NULL THEN q.payload
            ELSE json_set(q.payload,'$.permission_mode',q.resume_mode) END,
            '$.workspace_id',r.workspace_id)
            FROM runs r JOIN run_requests q ON q.run_id=r.id
            WHERE r.conversation_id=? AND r.id=? AND NOT r.detached AND r.status IN ('interrupted','failed','cancelled','paused')
            AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=r.id AND status='unknown')
            AND NOT EXISTS(SELECT 1 FROM run_checkpoints c WHERE c.run_id=r.id AND c.position!=(SELECT count(*) FROM messages WHERE conversation_id=r.conversation_id AND stopped_run IS NOT r.id))",
            params![chat,run],|r|r.get(0)).optional()
    }

    /// 显式补授权或收紧后，排队状态和恢复上限必须同时落库，避免启动前中断回到旧授权。
    pub fn requeue(&self, chat: i64, run: i64, mode: Option<&str>) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if tx.execute(
            "UPDATE runs SET status='queued',error=NULL,pause_requested=0
             WHERE id=?1 AND conversation_id=?2 AND NOT detached AND status IN ('interrupted','failed','cancelled','paused')
             AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=?1 AND status='unknown')
             AND NOT EXISTS(SELECT 1 FROM run_checkpoints c WHERE c.run_id=?1
               AND c.position!=(SELECT count(*) FROM messages WHERE conversation_id=?2 AND stopped_run IS NOT ?1))",
            params![run, chat],
        )? != 1 {return Ok(false);}
        if tx.execute(
            "UPDATE run_requests SET resume_mode=coalesce(?3,resume_mode)
             WHERE run_id=?1 AND conversation_id=?2",
            params![run, chat, mode],
        )? != 1
        {
            return Ok(false);
        }
        // 原失败尝试的候选文档仍可人工审阅，后续任务不再引用已失效的判断。
        tx.execute("DELETE FROM supervisor_suggestions WHERE run_id=?", [run])?;
        tx.execute(
            "UPDATE task_rounds SET candidate=NULL WHERE run_id=? AND candidate IS NOT NULL",
            [run],
        )?;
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
    fn implicit_permission_snapshot_keeps_queued_run_bound_to_original_mode() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "model")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run_with_images(
            chat,
            1,
            None,
            "test",
            &json!({}),
            &[],
            Some("read_only"),
        )?;
        store.set_run_status(run, "interrupted", None, &[])?;
        assert_eq!(
            store.resume_payload(chat, run)?.unwrap()["permission_mode"],
            "read_only"
        );
        Ok(())
    }

    #[test]
    fn queued_permission_changes_are_atomic_and_survive_interruption() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "model")?;
        let chat = store.create(1, None)?.id;
        let current = store.create_run(chat, 1, None, "running", &json!({}))?;
        store.set_run_status(current, "running", None, &[])?;
        let request = json!({"request_id":"queue","permission_mode":"workspace"});
        let next = store.create_run(chat, 1, None, "queued", &request)?;
        let changes = [(chat, current, "manual"), (chat, next, "read_only")];
        assert!(!store.apply_live_permissions(&changes, Some(next))?);
        assert!(store.db().query_row(
            "SELECT resume_mode IS NULL FROM run_requests WHERE run_id=?",
            [current],
            |row| row.get::<_, bool>(0)
        )?);
        assert!(store.apply_live_permissions(&changes, Some(current))?);
        store.interrupt_abandoned_runs(&[])?;
        assert_eq!(store.admission(chat, "queue")?.unwrap().1, request);
        for (_, run, mode) in changes {
            assert_eq!(
                store.resume_payload(chat, run)?.unwrap()["permission_mode"],
                mode
            );
        }
        Ok(())
    }

    #[test]
    fn resumed_run_keeps_changed_permission_without_changing_submission() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "model")?;
        let chat = store.create(1, None)?.id;
        let request = json!({"request_id":"first","permission_mode":"full"});
        let run = store.create_run(chat, 1, None, "test", &request)?;
        assert!(!store.update_run_permission(chat, run, "manual")?);
        store.set_run_status(run, "running", None, &[])?;
        assert!(!store.update_run_permission(chat + 1, run, "manual")?);
        assert!(store.update_run_permission(chat, run, "read_only")?);
        assert!(store.update_run_permission(chat, run, "invalid").is_err());
        store.set_run_status(run, "paused", None, &[])?;
        assert!(!store.update_run_permission(chat, run, "full")?);
        assert_eq!(store.admission(chat, "first")?.unwrap().1, request);
        assert_eq!(
            store.resume_payload(chat, run)?.unwrap()["permission_mode"],
            "read_only"
        );
        Ok(())
    }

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
        store.open_checkpoint(run, "test", 0)?;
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
    fn a_discussion_worker_cannot_supply_the_main_executors_missing_tool_output() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "main", &json!({}))?;
        store.set_run_status(run, "running", None, &[])?;
        store.open_checkpoint(run, "scope", 0)?;
        store.checkpoint(
            run,
            &[json!({"type":"function_call","call_id":"same","name":"read_file","arguments":"{}"})],
        )?;
        let worker = store.record_step(StepStart {
            run,
            agent: 1,
            kind: StepKind::Control,
            name: "supervisor_assignment",
            call_id: None,
            detail: None,
            worker: None,
            argument_digest: None,
        })?;
        let read = |worker| {
            store.record_step(StepStart {
                run,
                agent: 1,
                kind: StepKind::Tool,
                name: "read_file",
                call_id: Some("same"),
                detail: None,
                worker,
                argument_digest: None,
            })
        };
        let child = read(Some(worker))?;
        store.finish_tool(child, "completed", None, "independent only")?;
        assert_eq!(
            store.restore_exchange(run)?.outputs,
            vec![("same".into(), RecoveredOutput::NotExecuted)]
        );
        let main = read(None)?;
        store.finish_tool(main, "completed", None, "main result")?;
        let late = read(Some(worker))?;
        store.finish_tool(late, "completed", None, "independent late")?;
        store.interrupt_abandoned_runs(&["read_file"])?;
        assert!(store.requeue(chat, run, None)?);
        assert_eq!(
            store.restore_exchange(run)?.outputs,
            vec![(
                "same".into(),
                RecoveredOutput::Recorded("main result".into())
            )]
        );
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
        assert!(store.requeue(chat, run, Some("read_only"))?);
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
