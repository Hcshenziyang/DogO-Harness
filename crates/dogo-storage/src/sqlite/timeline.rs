//! 运行时间线和进度，不将调度者的完整输入暴露到公开消息中。
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    if !db.column_exists(None, "runs", "message_position")? {
        db.execute_batch("ALTER TABLE runs ADD COLUMN message_position INTEGER")?;
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS conversation_run_position ON runs(conversation_id,message_position)")?;
    Ok(())
}

pub struct TurnTrace {
    pub run: i64,
    pub continued_from: Option<i64>,
    pub timeline: Value,
    pub review: Value,
}

fn add_discussions(db: &Connection, chat: i64, run: i64, turn: &mut Value) -> Result<()> {
    let entries = super::discussions::rows(db, Some(chat), run)?;
    if !entries.is_empty() {
        turn["discussions"] = Value::Array(entries);
    }
    Ok(())
}

impl SqliteStore {
    /// 在同一个分页快照内取出公开追踪，避免按回合反复开关读事务。
    pub fn turn_traces(
        &self,
        chat: i64,
        start: i64,
        end: i64,
    ) -> Result<std::collections::HashMap<i64, TurnTrace>> {
        let db = self.db();
        db.prepare_cached(
            "SELECT r.message_position,r.id,r.status,t.continued_from FROM runs r
             LEFT JOIN task_rounds t ON t.run_id=r.id
             WHERE r.conversation_id=? AND r.message_position>=? AND r.message_position<? AND NOT r.detached",
        )?
        .query_map(params![chat, start, end], |row| {
            let trace = Self::trace(&db, row.get(1)?, &row.get::<_, String>(2)?, row.get(3)?)?;
            Ok((row.get(0)?, trace))
        })?
        .collect()
    }

    /// 未写入消息位置的失败、停止、执行中任务也必须核对会话归属。
    pub fn turn_trace(&self, chat: i64, run: i64) -> Result<Option<TurnTrace>> {
        let db = self.db();
        db.prepare_cached(
            "SELECT r.status,t.continued_from FROM runs r LEFT JOIN task_rounds t ON t.run_id=r.id
             WHERE r.conversation_id=? AND r.id=? AND NOT r.detached",
        )?
        .query_row(params![chat, run], |row| {
            Self::trace(&db, run, &row.get::<_, String>(0)?, row.get(1)?)
        })
        .optional()
    }

    /// 只从已确认归属的运行查询，完整参数和输出留在执行追踪中。
    fn trace(
        db: &Connection,
        run: i64,
        status: &str,
        continued_from: Option<i64>,
    ) -> Result<TurnTrace> {
        let mut steps = db
            .prepare_cached(
                "SELECT s.name,s.status,s.agent_id,substr(CASE WHEN json_valid(s.detail) THEN
             coalesce(json_extract(s.detail,'$.path'),json_extract(s.detail,'$.command'),
             json_extract(s.detail,'$.stage'),json_extract(s.detail,'$.name')) END,1,160),s.call_id,s.id,
             CASE WHEN s.status='failed' AND json_valid(s.result)
                THEN substr(json_extract(s.result,'$.error'),1,500) END
             FROM run_steps s WHERE s.run_id=? AND s.kind='tool'
             ORDER BY s.id DESC LIMIT 100",
            )?
            .query_map([run], |r| {
                Ok(
                    json!({"name":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,
                     "agent_id":r.get::<_,Option<i64>>(2)?,"label":r.get::<_,Option<String>>(3)?,
                     "call":r.get::<_,Option<String>>(4)?,"id":r.get::<_,i64>(5)?,"error":r.get::<_,Option<String>>(6)?}),
                )
            })?
            .collect::<Result<Vec<_>>>()?;
        steps.reverse();
        Ok(TurnTrace {
            run,
            continued_from,
            timeline: Value::Array(steps),
            review: Self::turn_review(db, run, status)?,
        })
    }

    pub fn add_progress(&self, chat: i64, mut progress: Value, managed: bool) -> Result<Value> {
        if managed {
            let db = self.db();
            if let Some(turns) = progress["turns"].as_array_mut() {
                for turn in turns {
                    if let Some(run) = turn["id"].as_i64() {
                        turn["task"] = super::tasks::snapshot(
                            &db,
                            chat,
                            run,
                            turn["permission_mode"].as_str(),
                        )?
                        .unwrap_or_default();
                        if turn["status"] != "queued" {
                            add_discussions(&db, chat, run, turn)?;
                        }
                    }
                }
            }
            if let Some(run) = progress["last_failure"]["id"].as_i64() {
                add_discussions(&db, chat, run, &mut progress["last_failure"])?;
            }
        }
        if managed
            && let Some(turn) = progress["turns"].get_mut(0)
            && let Some(run) = turn["id"].as_i64()
            && turn["status"] == "running"
        {
            let Some(trace) = self.turn_trace(chat, run)? else {
                return Ok(progress);
            };
            turn["timeline"] = trace.timeline;
            turn["review"] = trace.review;
            let (pausing, action) = self.db().query_row(
                "SELECT pause_requested,(SELECT json_object('kind',kind,'name',name)
                     FROM run_steps WHERE run_id=r.id AND status IN ('started','awaiting_approval')
                     ORDER BY id DESC LIMIT 1) FROM runs r WHERE id=?1 AND conversation_id=?2",
                params![run, chat],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, Option<Value>>(1)?)),
            )?;
            if pausing {
                turn["pausing"] = json!(true);
            }
            if let Some(action) = action {
                turn["activity"] = action;
            }
        }
        Ok(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_keeps_only_attached_traces_for_the_requested_chat_and_positions() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let other = store.create(1, None)?.id;
        let mut ids = vec![];
        for (owner, pos, detached) in [
            (chat, 1, false),
            (chat, 2, false),
            (other, 2, false),
            (chat, 3, true),
            (chat, 4, false),
        ] {
            let id = store.create_run(owner, 1, None, "test", &json!({}))?;
            let db = store.db();
            db.execute(
                "UPDATE runs SET status='succeeded',message_position=?,detached=? WHERE id=?",
                params![pos, detached, id],
            )?;
            db.execute("INSERT INTO run_steps(run_id,agent_id,kind,name,status,public_note,started_ms,finished_ms) VALUES(?1,1,'model','exec','succeeded',?2,10,60)",params![id,format!("note-{id}")])?;
            db.execute("INSERT INTO run_steps(run_id,agent_id,kind,name,status) VALUES(?1,1,'tool',?2,'succeeded')",params![id,format!("tool-{id}")])?;
            ids.push(id);
        }
        let traces = store.turn_traces(chat, 2, 4)?;
        assert_eq!(traces.len(), 1);
        let trace = &traces[&2];
        assert_eq!(trace.run, ids[1]);
        assert_eq!(trace.review["notes"], json!([format!("note-{}", ids[1])]));
        assert_eq!(trace.timeline[0]["name"], format!("tool-{}", ids[1]));
        assert_eq!(trace.review["ms"], 50);
        let one = store.turn_trace(chat, ids[1])?.unwrap();
        assert_eq!(one.timeline, trace.timeline);
        assert_eq!(one.review, trace.review);
        assert!(store.turn_trace(chat, ids[2])?.is_none());
        assert!(store.turn_trace(chat, ids[3])?.is_none());
        Ok(())
    }
}
