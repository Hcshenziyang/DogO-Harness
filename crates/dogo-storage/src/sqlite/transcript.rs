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
    )
}

/// 已有失败任务（包括尚未恢复的断点）也要在重试清空 runs.error 前归档。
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

pub(super) fn coordinated(db: &Connection, run: i64) -> Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM run_steps WHERE run_id=? AND kind='control' AND name='supervisor_dialogue'",
    )?
    .exists([run])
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
    pub(super) fn turn_review(db: &Connection, run: i64, status: &str) -> Result<Value> {
        let (count, ms, mut notes, tokens): (i64, i64, Value, i64) = db
            .prepare_cached(
                "SELECT count(*),coalesce(sum(max(0,finished_ms-started_ms)),0),
             json_group_array(public_note ORDER BY id) FILTER (WHERE kind='model' AND public_note IS NOT NULL),
             coalesce(sum(json_extract(m.meter,'$.tokens')),0)
             FROM run_steps s LEFT JOIN model_usage m ON m.step_id=s.id
             WHERE s.run_id=? AND s.finished_ms IS NOT NULL
               AND (s.kind='model' OR (s.kind='control' AND m.step_id IS NOT NULL
                    AND s.name NOT IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment')))",
            )?
            .query_row([run], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?,r.get(3)?)))?;
        // 调度者负责对话时，执行者的中间正文属于私有轨迹，旧版兜底也不能再读取。
        if coordinated(db, run)? {
            notes = json!([]);
        } else if matches!(status, "failed" | "interrupted")
            && count > 0
            && notes.as_array().is_some_and(Vec::is_empty)
        {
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
        let failures = db
            .prepare_cached("SELECT error,partial FROM run_failures WHERE run_id=? ORDER BY id")?
            .query_map([run], |r| {
                Ok(json!({"error":r.get::<_,String>(0)?,"partial":r.get::<_,String>(1)?}))
            })?
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"tokens":tokens,"count":count,"ms":ms,"notes":notes,"failures":failures}))
    }

    /// 仅管理端的命令卡使用。以真实步骤定位，避免不同执行者复用调用号时串回执。
    pub fn managed_command(
        &self,
        chat: i64,
        run: i64,
        step: i64,
    ) -> Result<Option<(String, String)>> {
        use rusqlite::OptionalExtension;
        self.db()
            .prepare_cached(
                "SELECT json_extract(s.detail,'$.command'),s.result FROM run_steps s
             JOIN runs r ON r.id=s.run_id
             WHERE r.conversation_id=?1 AND r.id=?2 AND s.id=?3 AND NOT r.detached
             AND EXISTS (SELECT 1 FROM run_steps d WHERE d.run_id=r.id
                         AND d.kind='control' AND d.name='supervisor_dialogue')
             AND s.kind='tool' AND s.name='run_command' AND s.status IN ('completed','failed')
             AND s.result IS NOT NULL AND json_valid(s.detail)
             AND json_extract(s.detail,'$.approval') IN ('automatic','manual')
             AND json_type(s.detail,'$.command')='text'",
            )?
            .query_row(params![chat, run, step], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
    }

    /// 未提交的失败轮按当时的消息位置插回桌面页。已成功或已取消的轮次用原问题挂载历史。
    pub fn failed_questions(
        &self,
        chat: i64,
        start: i64,
        before: Option<i64>,
    ) -> Result<Vec<(i64, Value)>> {
        self.db().prepare_cached("SELECT f.position,r.id,r.input,r.agent_id,json_extract(q.payload,'$.images')
            FROM runs r JOIN run_requests q ON q.run_id=r.id JOIN run_failures f ON f.run_id=r.id
            WHERE r.conversation_id=?1 AND r.detached=0 AND r.status IN ('failed','interrupted')
            AND f.id=(SELECT min(id) FROM run_failures WHERE run_id=r.id)
            AND f.position>=?2 AND (?3 IS NULL OR f.position<?3)
            AND NOT EXISTS(SELECT 1 FROM messages WHERE stopped_run=r.id)
            ORDER BY f.position,r.id")?
            .query_map(params![chat,start,before],|r|Ok((r.get(0)?,json!({
                "role":"user","trace_id":r.get::<_,i64>(1)?, "content":r.get::<_,String>(2)?,
                "agent_id":r.get::<_,i64>(3)?, "images":r.get::<_,Option<Value>>(4)?,
                "status":"failed"
            }))))?.collect()
    }
}
