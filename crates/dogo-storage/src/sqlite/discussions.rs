//! 同一运行内，讨论独立于执行历史。调度 Agent 明确决定介入时，
//! 答复与新增执行指令同事务提交，恢复时无需重放已经处理过的决定。
pub(super) mod workers;
use super::SqliteStore;
use rusqlite::{Connection, Error, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS run_discussions(
            id INTEGER PRIMARY KEY,
            run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            request_id TEXT, message TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','answered','failed')),
            answer TEXT, reason TEXT, ordinal INTEGER, superseded INTEGER NOT NULL DEFAULT 0,
            revisit_after INTEGER CHECK(revisit_after BETWEEN 1 AND 1024),
            deadline_batch INTEGER CHECK(deadline_batch>=0),
            CHECK((revisit_after IS NULL)=(deadline_batch IS NULL)),
            UNIQUE(run_id,request_id), UNIQUE(run_id,ordinal),
            FOREIGN KEY(run_id,ordinal) REFERENCES run_steering(run_id,ordinal)
         ) STRICT;
         CREATE INDEX IF NOT EXISTS discussion_order ON run_discussions(run_id,id);
         CREATE TABLE IF NOT EXISTS supervisor_boards(
            run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
            scope TEXT NOT NULL, project_id INTEGER,
            board TEXT NOT NULL CHECK(json_type(board)='object' AND octet_length(board)<=16384)
         ) STRICT;",
    )
}

/// 交付、暂停、脱离会话或调度未开启时，禁止再写入模型决定。
fn active(db: &Connection, run: i64) -> Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM runs r JOIN task_rounds t ON r.id=t.run_id
         JOIN supervisor_states s ON r.id=s.run_id
         WHERE r.id=? AND r.status='running' AND NOT r.pause_requested AND NOT r.detached
           AND length(t.scope)>0 AND t.supervisor_off IS NULL
           AND json_extract(s.state,'$.policy.enabled')=1",
    )?
    .exists([run])
}

pub(super) fn pending(db: &Connection, run: i64) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM run_discussions WHERE run_id=?1 AND status='pending'
                       UNION ALL SELECT 1 FROM discussion_agents WHERE run_id=?1 AND status IN ('running','paused')")?
        .exists([run])
}

// 已经独立分派的讨论可在后台等待。尚未开始处理的普通发言依旧按顺序受理。
fn eligible(db: &Connection, run: i64, id: i64, failed: bool) -> Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM run_discussions d
         WHERE d.run_id=?1 AND d.id=?2 AND d.status='pending' AND (NOT d.superseded OR ?3)
           AND NOT EXISTS(SELECT 1 FROM run_discussions prev
             WHERE prev.run_id=d.run_id AND prev.id<d.id AND prev.status='pending'
             AND NOT EXISTS(SELECT 1 FROM discussion_agents a
                 WHERE a.run_id=prev.run_id AND a.discussion_id=prev.id))",
    )?
    .exists(params![run, id, failed])
}

// 进度接口要核对会话归属。只读取展示字段，私有工作区和原始模型输出均不出库。
pub(super) fn rows(db: &Connection, chat: Option<i64>, run: i64) -> Result<Vec<Value>> {
    let mut query = db.prepare_cached(
        "SELECT d.id,d.message,d.status,d.answer,d.reason,d.ordinal,s.message,d.superseded,
                d.revisit_after,d.deadline_batch
         FROM run_discussions d JOIN runs r ON r.id=d.run_id
         LEFT JOIN run_steering s ON s.run_id=d.run_id AND s.ordinal=d.ordinal
         WHERE d.run_id=?1 AND (?2 IS NULL OR r.conversation_id=?2) AND NOT r.detached ORDER BY d.id",
    )?;
    let mut rows = query
        .query_map(params![run, chat], |r| {
            let mut row = json!({
                "id": r.get::<_, i64>(0)?,
                "message": r.get::<_, String>(1)?,
                "status": r.get::<_, String>(2)?,
            });
            if r.get::<_, bool>(7)? {
                row["superseded"] = json!(true);
            }
            if let Some(answer) = r.get::<_, Option<String>>(3)? {
                row["answer"] = json!(answer);
                row["reason"] = json!(r.get::<_, String>(4)?);
            }
            if let Some(ordinal) = r.get::<_, Option<i64>>(5)? {
                row["ordinal"] = json!(ordinal);
                row["instruction"] = json!(r.get::<_, String>(6)?);
            }
            if let Some(after) = r.get::<_, Option<i64>>(8)? {
                row["revisit_after"] = json!(after);
                row["deadline_batch"] = json!(r.get::<_, i64>(9)?);
            }
            Ok(row)
        })?
        .collect::<Result<Vec<_>>>()?;
    workers::attach(db, run, &mut rows)?;
    Ok(rows)
}

/// 工作区是调度 Agent 自己维护的 JSON 文档。空对象也写入，避免删除后重新读出旧轮内容。
fn save_board(db: &Connection, run: i64, board: &Value) -> Result<()> {
    if !board.is_object() || board.to_string().len() > 16 * 1024 {
        return Err(Error::InvalidQuery);
    }
    db.execute(
        "INSERT INTO supervisor_boards(run_id,scope,project_id,board)
         SELECT r.id,t.scope,c.project_id,?2 FROM runs r JOIN task_rounds t ON t.run_id=r.id
         JOIN conversations c ON c.id=r.conversation_id WHERE r.id=?1
         ON CONFLICT(run_id) DO UPDATE SET board=excluded.board,project_id=excluded.project_id",
        params![run, board],
    )?;
    Ok(())
}

impl SqliteStore {
    /// 已受理的请求可在运行结束后重查，重试不得改投其他回合。
    pub fn discussion_request(&self, chat: i64, run: i64, key: &str) -> Result<Option<String>> {
        self.db()
            .query_row(
                "SELECT d.message FROM run_discussions d JOIN runs r ON r.id=d.run_id
             WHERE r.conversation_id=? AND r.id=? AND d.request_id=? AND NOT r.detached",
                params![chat, run, key],
                |r| r.get(0),
            )
            .optional()
    }

    /// 返回持久化编号，0 表示已关闭或达到容量。请求去重由上层在同一把队列锁内进行。
    pub fn enqueue_discussion(&self, run: i64, key: Option<&str>, message: &str) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if message.trim().is_empty() || message.len() > 16 * 1024 || !active(&tx, run)? {
            return Ok(0);
        }
        let id = tx
            .query_row(
                "INSERT INTO run_discussions(run_id,request_id,message)
             SELECT ?1,?2,?3 WHERE (
                 SELECT count(*)<64 AND count(*) FILTER(WHERE status='pending' AND NOT EXISTS (
                    SELECT 1 FROM discussion_agents a WHERE a.discussion_id=run_discussions.id))<8
                    AND coalesce(sum(octet_length(message)),0)+octet_length(?3)<=65536
                 FROM run_discussions WHERE run_id=?1)
             RETURNING id",
                params![run, key, message],
                |r| r.get(0),
            )
            .optional()?;
        tx.commit()?;
        Ok(id.unwrap_or(0))
    }

    /// 返回本轮全部讨论，按受理顺序展示。恢复时据此还原待答列表和预约。
    pub fn discussions(&self, run: i64) -> Result<Vec<Value>> {
        rows(&self.db(), None, run)
    }

    /// 仅提供已交付运行或同一任务已接续暂停轮的公开问答。不提供其他环境、理由和内部决定。
    pub fn recent_discussion_dialogue(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query = db.prepare_cached(
            "SELECT d.message,d.answer FROM runs r JOIN task_rounds t ON t.run_id=r.id
             JOIN agents a ON a.id=r.agent_id
             JOIN runs prior ON prior.conversation_id=r.conversation_id AND prior.agent_id=r.agent_id
             JOIN task_rounds p ON p.run_id=prior.id AND p.scope=t.scope
             JOIN run_discussions d ON d.run_id=prior.id
             WHERE r.id=?1 AND length(t.scope)>0 AND NOT r.detached AND NOT prior.detached AND prior.id<r.id
             AND d.status='answered' AND NOT a.deleted AND prior.workspace_id IS r.workspace_id
             AND ((prior.status='paused' AND p.task_id=t.task_id AND p.ordinal<t.ordinal)
               OR (prior.status='succeeded' AND EXISTS (
                 SELECT 1 FROM messages m WHERE m.conversation_id=prior.conversation_id
                   AND m.position=prior.final_position AND m.agent_id=prior.agent_id
                   AND m.stopped_run IS NULL AND json_extract(m.payload,'$.role')='assistant')))
             AND coalesce(json_extract(a.preferences,'$.history_mode'),'same') IN ('same','dialogue')
             ORDER BY prior.id DESC,d.id DESC LIMIT 6",
        )?;
        let mut rows = query
            .query_map([run], |r| {
                Ok(json!({"message":r.get::<_,String>(0)?, "answer":r.get::<_,String>(1)?}))
            })?
            .collect::<Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// 调度者上轮发出的增量与用户原话分开传递。仅同一任务的后续调度可取用。
    pub fn previous_adjustments(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare_cached(
            "SELECT p.ordinal,d.id,s.message FROM task_rounds t JOIN runs r ON r.id=t.run_id
             JOIN task_rounds p ON p.task_id=t.task_id AND p.ordinal<t.ordinal AND p.scope=t.scope
             JOIN runs prior ON prior.id=p.run_id AND prior.conversation_id=r.conversation_id
             JOIN run_discussions d ON d.run_id=p.run_id
             JOIN run_steering s ON s.run_id=d.run_id AND s.ordinal=d.ordinal
             WHERE r.id=? AND NOT r.detached AND NOT prior.detached AND prior.status IN ('succeeded','paused')
              AND prior.agent_id=r.agent_id AND prior.workspace_id IS r.workspace_id AND length(t.scope)>0
             ORDER BY p.ordinal DESC,d.id DESC LIMIT 8")?;
        let mut rows = query
            .query_map([run], |r| {
                Ok(json!({"round":r.get::<_,i64>(0)?,
            "discussion_id":r.get::<_,i64>(1)?,"instruction":r.get::<_,String>(2)?}))
            })?
            .collect::<Result<Vec<_>>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// 先收束这条讨论自己的执行者；其他讨论的在途工作不阻塞答复。执行指令与已有引导共用序号。
    pub fn complete_discussion(
        &self,
        run: i64,
        id: i64,
        decision: &Value,
        ordinal: Option<usize>,
    ) -> Result<bool> {
        let ordinal = ordinal.map(|n| n as i64);
        let answer = decision["answer"].as_str().ok_or(Error::InvalidQuery)?;
        let reason = decision["reason"].as_str().unwrap_or_default();
        let failed = decision["failed"] == true;
        let revisit = decision["revisit_after"].as_i64();
        let deadline = decision["deadline_batch"].as_i64();
        let requested =
            !decision["revisit_after"].is_null() || !decision["deadline_batch"].is_null();
        if requested
            && (failed || !matches!(revisit, Some(1..=1024)) || !matches!(deadline, Some(0..)))
        {
            return Err(Error::InvalidQuery);
        }
        let instruction = decision["instruction"]
            .as_str()
            .filter(|s| !s.trim().is_empty());
        if answer.trim().is_empty()
            || answer.len() > 16 * 1024
            || reason.len() > 2048
            || instruction.is_some_and(|s| s.len() > 8192)
            || instruction.is_some() != ordinal.is_some()
            || (failed && (instruction.is_some() || decision.get("board").is_some()))
        {
            return Err(Error::InvalidQuery);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        if !active(&tx,run)? || !eligible(&tx,run,id,failed)?
            || tx.prepare_cached("SELECT 1 FROM discussion_agents WHERE run_id=?1 AND discussion_id=?2 AND status IN ('running','paused')")?.exists(params![run,id])? {
            return Ok(false);
        }
        if let Some(text) = instruction {
            let created = tx.execute(
                "INSERT INTO run_steering(run_id,ordinal,message)
                 SELECT ?1,?2,?3 WHERE ?2=(SELECT coalesce(max(ordinal),0)+1 FROM run_steering WHERE run_id=?1)",
                params![run, ordinal, text],
            )?;
            if created != 1 {
                return Ok(false);
            }
        }
        if let Some(board) = decision.get("board") {
            save_board(&tx, run, board)?;
        }
        let status = if failed { "failed" } else { "answered" };
        tx.execute(
            "UPDATE run_discussions SET answer=?,reason=?,status=?,ordinal=?,revisit_after=?,deadline_batch=?
             WHERE id=? AND run_id=?",
            params![answer, reason, status, ordinal, revisit, deadline, id, run],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// 仅明确续办同一个主任务且会话、授权身份、环境和项目一致时，继承前一轮工作区。
    pub fn discussion_board(&self, run: i64) -> Result<Value> {
        self.db()
            .query_row(
                "SELECT b.board FROM task_rounds t JOIN runs r ON r.id=t.run_id
             JOIN conversations c ON c.id=r.conversation_id
             JOIN agents a ON a.id=r.agent_id AND NOT a.deleted
             JOIN task_rounds p ON p.task_id=t.task_id AND p.ordinal<=t.ordinal
             JOIN runs prior ON prior.id=p.run_id JOIN supervisor_boards b ON b.run_id=p.run_id
             WHERE r.id=? AND length(t.scope)>0 AND NOT r.detached AND NOT prior.detached
             AND prior.conversation_id=r.conversation_id AND prior.agent_id=r.agent_id
             AND b.scope=t.scope AND p.scope=t.scope AND b.project_id IS c.project_id
             AND prior.workspace_id IS r.workspace_id
             AND (p.run_id=t.run_id OR coalesce(json_extract(a.preferences,'$.history_mode'),'same')='same')
             ORDER BY p.ordinal DESC LIMIT 1",
                [run],
                |r| r.get(0),
            )
            .optional()
            .map(|value| value.unwrap_or_else(|| json!({})))
    }

    /// 整体替换私有工作区，不创建任务、执行指令或新的知识条目。
    pub fn set_discussion_board(&self, run: i64, board: &Value) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if !active(&tx, run)? {
            return Err(Error::InvalidQuery);
        }
        save_board(&tx, run, board)?;
        tx.commit()
    }
}

#[cfg(test)]
mod tests;
