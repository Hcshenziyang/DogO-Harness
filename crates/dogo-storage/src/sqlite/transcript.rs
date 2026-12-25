//! 管理端的失败历史与公开进度独立于模型历史，重试不增加消息位置，成功后仍能回看。
use super::SqliteStore;
use rusqlite::{Connection, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    if !db.column_exists(None, "run_steps", "public_note")? {
        db.execute_batch("ALTER TABLE run_steps ADD COLUMN public_note TEXT")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_failures (
        id INTEGER PRIMARY KEY, run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
        position INTEGER NOT NULL, error TEXT NOT NULL, partial TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS failure_history ON run_failures(run_id,id);",
    )?;
    // 已有失败任务（包括尚未恢复的断点）也要在重试清空 runs.error 前归档。
    archive_missing(db)
}

pub(super) fn archive_missing(db: &Connection) -> Result<()> {
    db.execute(
        "INSERT INTO run_failures(run_id,position,error,partial)
        SELECT r.id,coalesce(c.position,(SELECT min(message_position) FROM runs
                WHERE conversation_id=r.conversation_id AND id>r.id AND detached=0),
                (SELECT count(*) FROM messages WHERE conversation_id=r.conversation_id)),
            coalesce(r.error,'任务中断'),''
        FROM runs r LEFT JOIN run_checkpoints c ON c.run_id=r.id
        WHERE r.status IN ('failed','interrupted') AND r.detached=0
        AND NOT EXISTS(SELECT 1 FROM run_failures WHERE run_id=r.id)",
        [],
    )?;
    Ok(())
}

impl SqliteStore {
    pub fn public_note(&self, step: i64, text: &str) -> Result<()> {
        self.db().execute(
            "UPDATE run_steps SET public_note=? WHERE id=? AND kind='model'",
            params![text, step],
        )?;
        Ok(())
    }

    /// 只返回公开说明与推理计时，不读取协议层的私有推理字段。
    pub fn turn_review(&self, run: i64) -> Result<Value> {
        let db = self.db();
        let (count, ms, mut notes): (i64, i64, Value) = db.query_row(
            "SELECT count(*),coalesce(sum(max(0,finished_ms-started_ms)),0),
             json_group_array(public_note ORDER BY id) FILTER (WHERE public_note IS NOT NULL)
             FROM run_steps WHERE run_id=? AND kind='model' AND finished_ms IS NOT NULL",
            [run],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if count > 0 && notes.as_array().is_some_and(Vec::is_empty) {
            // 升级前已失败的任务从断点恢复公开的工具前说明，不返回整条消息。
            notes = db.query_row(
                "SELECT json_group_array(json_extract(m.value,'$.content'))
                FROM run_checkpoints c JOIN runs r ON r.id=c.run_id, json_each(c.exchange) m
                WHERE c.run_id=? AND r.status IN ('failed','interrupted')
                    AND json_extract(m.value,'$.role')='assistant'
                    AND json_type(m.value,'$.content')='text'
                    AND json_extract(c.exchange,'$['||(m.key+1)||'].type')='function_call'",
                [run],
                |row| row.get(0),
            )?;
        }
        let (tokens, warned):(i64,bool)=db.query_row("SELECT coalesce(sum(json_extract(meter,'$.tokens')),0),
            EXISTS(SELECT 1 FROM run_steps WHERE run_id=?1 AND name='replan')
            FROM model_usage WHERE step_id IN (SELECT id FROM run_steps WHERE run_id=?1 AND kind='model')",
            [run], |r|Ok((r.get(0)?,r.get(1)?)))?;
        let failures = db
            .prepare("SELECT error,partial FROM run_failures WHERE run_id=? ORDER BY id")?
            .query_map([run], |r| {
                Ok(json!({"error":r.get::<_,String>(0)?,"partial":r.get::<_,String>(1)?}))
            })?
            .collect::<Result<Vec<_>>>()?;
        Ok(
            json!({"tokens":tokens,"warned":warned,"count":count,"ms":ms,"notes":notes,"failures":failures}),
        )
    }

    /// 未提交的失败轮按当时的消息位置插回桌面页。已成功或已取消的轮次用原问题挂载历史。
    pub fn failed_questions(
        &self,
        chat: i64,
        start: i64,
        before: Option<i64>,
    ) -> Result<Vec<(i64, Value)>> {
        self.db().prepare("SELECT f.position,r.id,r.input,r.agent_id,json_extract(q.payload,'$.images')
            FROM runs r JOIN run_requests q ON q.run_id=r.id JOIN run_failures f ON f.run_id=r.id
            WHERE r.conversation_id=?1 AND r.detached=0 AND r.status IN ('failed','interrupted')
            AND f.id=(SELECT min(id) FROM run_failures WHERE run_id=r.id)
            AND f.position>=?2 AND (?3 IS NULL OR f.position<?3)
            AND NOT EXISTS(SELECT 1 FROM messages WHERE stopped_run=r.id)
            AND NOT EXISTS(SELECT 1 FROM task_nodes WHERE run_id=r.id)
            ORDER BY f.position,r.id")?
            .query_map(params![chat,start,before],|r|Ok((r.get(0)?,json!({
                "role":"user","trace_id":r.get::<_,i64>(1)?, "content":r.get::<_,String>(2)?,
                "agent_id":r.get::<_,i64>(3)?, "images":r.get::<_,Option<Value>>(4)?,
                "status":"failed"
            }))))?.collect()
    }
}
