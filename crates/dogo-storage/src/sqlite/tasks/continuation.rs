//! 普通发言先独立受理。只有调度者明确选中一条可接续的历史任务，才把新运行关联到该任务。
//! 旧运行、已发消息、原始请求和工具断点都不重写。
use super::{
    Connection, Result, SqliteStore, TaskContext, Value, json, params, remaining_goal_bytes,
};
use rusqlite::OptionalExtension;

/// 原任务必须是该任务的最后一轮，且所属会话、执行身份和模型绑定可核对。
/// 暂停项可跨用户发言。已交付项只提供与手动「继续任务」一致的最近一次交付。
const TARGETS: &str = "
 SELECT prev.id,old.task_id,old.ordinal,old.scope,prev.workspace_id,prev.status,
        substr(root.input,1,400),substr(prev.input,1,260),q.resume_mode,
        json_extract(old.receipt,'$.limit'), json_extract(old.receipt,'$.limit_reason'),
        prev.workspace_id IS NOT r.workspace_id,octet_length(r.input),req.resume_mode
 FROM runs r JOIN task_rounds cur ON cur.run_id=r.id JOIN run_requests req ON req.run_id=r.id
 JOIN agents a ON a.id=r.agent_id AND NOT a.deleted
 JOIN runs prev ON prev.conversation_id=r.conversation_id AND prev.id<r.id AND prev.agent_id=r.agent_id
 JOIN task_rounds old ON old.run_id=prev.id JOIN runs root ON root.id=old.task_id
 JOIN run_requests q ON q.run_id=prev.id
 WHERE r.id=?1 AND r.status='running' AND NOT r.pause_requested AND NOT r.detached
   AND cur.task_id=r.id AND cur.ordinal=1 AND cur.scope IS NOT NULL
   AND coalesce(json_extract(a.preferences,'$.history_mode'),'same') IN ('same','dialogue')
   AND json_extract(req.payload,'$.acceptance') IS NULL
   AND NOT prev.detached AND NOT root.detached AND root.conversation_id=r.conversation_id
   AND old.scope IS NOT NULL AND old.supervisor_off IS NULL
   AND (prev.status='paused' OR (prev.status='succeeded' AND old.scope=cur.scope
        AND prev.id=(SELECT max(id) FROM runs WHERE conversation_id=r.conversation_id AND id<r.id)))
   AND NOT EXISTS (SELECT 1 FROM task_rounds later WHERE later.task_id=old.task_id AND later.ordinal>old.ordinal)
   AND NOT EXISTS (SELECT 1 FROM session_deliveries WHERE run IN (r.id,prev.id))
   AND NOT EXISTS (SELECT 1 FROM run_steps WHERE run_id=prev.id AND status='unknown')
   AND NOT EXISTS (SELECT 1 FROM run_steps WHERE run_id=r.id AND (kind IN ('tool','model') OR worker_step IS NOT NULL))
   AND NOT EXISTS (SELECT 1 FROM discussion_agents WHERE run_id=r.id)
   AND NOT EXISTS (SELECT 1 FROM run_steering WHERE run_id=r.id)
   AND (?2 IS NULL OR prev.id=?2) ORDER BY prev.id DESC";

fn prior_summary(db: &Connection, run: i64) -> Result<Value> {
    // 只展示操作统计和公开的暂停原因。调度者不能通过候选目录读取旧的参数、回执或私有稿。
    db.query_row(
        "SELECT json_object('paused_for',(SELECT substr(coalesce(nullif(json_extract(event,'$.message'),''),
            json_extract(event,'$.reason')),1,800) FROM supervisor_events WHERE run_id=?1
            AND json_extract(event,'$.action')='pause'
            AND NOT EXISTS(SELECT 1 FROM run_steps n WHERE n.run_id=?1 AND n.id>json_extract(event,'$.step_cursor')
                AND (n.kind='model' OR n.name='supervisor_dialogue'))
            ORDER BY id DESC LIMIT 1),
            'tool_steps',count(*),'completed',count(*) FILTER (WHERE status='completed'),
            'failed',count(*) FILTER (WHERE status='failed'))
         FROM run_steps WHERE run_id=?1 AND kind='tool'",[run],|r| r.get(0))
}

pub struct LinkedTask {
    pub context: TaskContext,
    pub mode: Option<&'static str>,
    pub limit: Option<String>,
    pub reason: Option<String>,
}

impl SqliteStore {
    /// 供管理端按物理消息游标插入暂停快照。多个暂停可落在同一条正式消息之前。
    pub fn paused_questions(
        &self,
        chat: i64,
        start: i64,
        before: Option<i64>,
    ) -> Result<Vec<(i64, Value)>> {
        let db = self.db();
        let mut statement=db.prepare_cached(
            "WITH pending AS (SELECT r.id,r.input,r.agent_id,json_extract(q.payload,'$.images') AS images,
                coalesce(c.context_end,c.position,(SELECT min(message_position) FROM runs
                    WHERE conversation_id=r.conversation_id AND id>r.id AND NOT detached),
                    (SELECT coalesce(max(position)+1,0) FROM messages WHERE conversation_id=r.conversation_id)) AS pos
                FROM runs r LEFT JOIN run_checkpoints c ON c.run_id=r.id
                LEFT JOIN run_requests q ON q.run_id=r.id
                WHERE r.conversation_id=?1 AND r.status='paused' AND NOT r.detached
                AND NOT EXISTS (SELECT 1 FROM messages WHERE stopped_run=r.id))
             SELECT pos,id,input,agent_id,images,EXISTS(SELECT 1 FROM run_steps s WHERE s.run_id=p.id AND s.status='unknown'),
                (SELECT name='loop_pause' FROM run_steps WHERE run_id=p.id ORDER BY id DESC LIMIT 1)
             FROM pending p WHERE pos>=?2 AND (?3 IS NULL OR pos<?3) ORDER BY pos,id")?;
        statement.query_map(params![chat,start,before],|r|{
            let run:i64=r.get(1)?;
            let task=super::snapshot(&db,chat,run,None)?.unwrap_or_default();
            let paused=json!({"id":run,"message":r.get::<_,String>(2)?,"images":r.get::<_,Option<Value>>(4)?,
                "unknown":r.get::<_,bool>(5)?,"loop_pause":r.get::<_,Option<bool>>(6)?,
                "continued_by":task["continued_by"],"task":task});
            Ok((r.get(0)?,json!({"id":format!("paused:{run}"),"trace_id":run,"role":"user","status":"paused",
                "agent_id":r.get::<_,i64>(3)?,"content":paused["message"],"images":paused["images"],
                "continued_from":task["continued_from"],"paused_turn":paused})))
        })?.collect()
    }

    /// scope 由调用方根据当前模型和候选原工作目录重算，绝不交给模型选择或填写。
    pub fn continuation_options(
        &self,
        run: i64,
        scope: impl Fn(Option<i64>) -> String,
    ) -> Result<Vec<Value>> {
        let db = self.db();
        let mut stmt = db.prepare_cached(TARGETS)?;
        let mut rows = stmt.query(params![run, Option::<i64>::None])?;
        let mut out = Vec::new();
        let mut room = 24 * 1024usize;
        while let Some(row) = rows.next()? {
            let workspace: Option<i64> = row.get(4)?;
            if row.get::<_, String>(3)? != scope(workspace) {
                continue;
            }
            let id: i64 = row.get(0)?;
            let task: i64 = row.get(1)?;
            if row.get::<_, i64>(12)? as usize > remaining_goal_bytes(&db, task)? {
                continue;
            }
            let mut item = prior_summary(&db, id)?;
            item["run_id"] = json!(id);
            item["task_id"] = json!(task);
            item["status"] = json!(row.get::<_, String>(5)?);
            item["goal"] = json!(row.get::<_, String>(6)?);
            if id != task {
                item["last_request"] = json!(row.get::<_, String>(7)?);
            }
            item["workspace_id"] = json!(workspace);
            item["workspace_changed"] = json!(row.get::<_, bool>(11)?);
            let cost = item.to_string().len();
            if cost > room {
                break;
            }
            room -= cost;
            out.push(item);
        }
        Ok(out)
    }

    /// scope、候选状态、最新轮次和有效权限均在事务内重验。保留新请求的去重键与独立断点。
    pub fn continue_task(
        &self,
        run: i64,
        previous: i64,
        scope: &str,
        original_scope: impl Fn(Option<i64>) -> String,
    ) -> Result<Option<LinkedTask>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let Some((task, round, old_scope, workspace, mode, limit, reason, input_len, current)) = tx
            .query_row(TARGETS, params![run, previous], |row| {
                Ok((
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, Option<String>>(13)?,
                ))
            })
            .optional()?
        else {
            return Ok(None);
        };
        if original_scope(workspace) != old_scope {
            return Ok(None);
        }
        if input_len as usize > remaining_goal_bytes(&tx, task)? {
            return Ok(None);
        }
        if tx.execute(
            "UPDATE task_rounds SET task_id=?2,ordinal=?3,continued_from=?4
             WHERE run_id=?1 AND scope=?5 AND task_id=run_id",
            params![run, task, round + 1, previous, scope],
        )? != 1
        {
            return Ok(None);
        }
        let Some(ctx) = Self::context_in(&tx, run, scope)? else {
            return Ok(None);
        };
        // 后续恢复也必须遵循接续时的上限。调度者无法借新请求放宽用户或上一轮收紧的权限。
        let bound = match (current.as_deref(), mode.as_deref()) {
            (Some(now), Some(old)) => super::effective(Some(now), Some(old)),
            (Some(now), None) => super::effective(Some(now), Some("manual")),
            (None, Some(old)) => super::effective(None, Some(old)),
            _ => None,
        };
        tx.execute(
            "UPDATE run_requests SET resume_mode=?2 WHERE run_id=?1",
            params![run, bound],
        )?;
        if tx.execute(
            "UPDATE supervisor_states SET state=json_set(state,'$.state.limit',?2,
            '$.state.limit_reason',?3,'$.state.dialogue.started',json('true'),
            '$.state.critical',json(CASE WHEN ?4 THEN 'true' ELSE 'false' END)) WHERE run_id=?1",
            params![run, limit, reason, ctx.acceptance.is_some()],
        )? != 1
        {
            return Ok(None);
        }
        tx.execute("UPDATE task_rounds SET receipt=json_set(coalesce(receipt,'{}'),'$.limit',?2,'$.limit_reason',?3)
            WHERE run_id=?1",params![run,limit,reason])?;
        tx.commit()?;
        Ok(Some(LinkedTask {
            context: ctx,
            mode: bound,
            limit,
            reason,
        }))
    }

    /// 仅把上轮状态和公开暂停说明交给调度者。工作区变化后不能沿用旧目录的操作记录。
    pub fn continuation_info(&self, run: i64) -> Result<Option<Value>> {
        let db = self.db();
        let source = db
            .query_row(
                "SELECT prev.id,prev.status,prev.workspace_id IS NOT cur.workspace_id
             FROM task_rounds t JOIN runs cur ON cur.id=t.run_id
             JOIN runs prev ON prev.id=t.continued_from AND prev.conversation_id=cur.conversation_id
             WHERE t.run_id=?1 AND NOT cur.detached AND NOT prev.detached",
                [run],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, status, changed)) = source else {
            return Ok(None);
        };
        let mut value = prior_summary(&db, id)?;
        drop(db);
        value["run_id"] = json!(id);
        value["status"] = json!(status);
        value["workspace_changed"] = json!(changed);
        if !changed {
            value["actions"] = json!(self.run_actions(id)?);
        }
        Ok(Some(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    fn scope(_: Option<i64>) -> String {
        "scope".into()
    }
    fn start(store: &SqliteStore, chat: i64, goal: &str, mode: &str) -> Result<i64> {
        let run = store.create_run_with_images(chat, 1, None, goal, &json!({}), &[], Some(mode))?;
        store.set_run_status(run, "running", None, &[])?;
        store.task_context(run, "scope")?.unwrap();
        store.open_checkpoint(run, "scope", 0)?;
        store.supervisor_record(
            run,
            &json!({"state":{"dialogue":{},"revision":0}}),
            &Value::Null,
        )?;
        Ok(run)
    }
    #[test]
    fn v17_hidden_pause_is_visible_after_migration_without_rewriting_the_exchange() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        // 模拟旧版停止快照被替换后，最早两条实体消息的物理位置已经是 2、3。
        store.db().execute(
            "INSERT INTO messages(conversation_id,position,agent_id,payload)
             VALUES(?1,2,1,?2),(?1,3,1,?3)",
            params![
                chat,
                json!({"role":"user","content":"earlier"}),
                json!({"role":"assistant","content":"ok"})
            ],
        )?;
        let previous = start(&store, chat, "original", "read_only")?;
        store.db().execute(
            "UPDATE run_checkpoints SET position=2 WHERE run_id=?",
            [previous],
        )?;
        let private = json!({"role":"assistant","content":"unsubmitted draft"});
        store.checkpoint(previous, std::slice::from_ref(&private))?;
        store.set_run_status(previous, "paused", None, &[])?;
        let cancelled = start(&store, chat, "new input", "full")?;
        store.stop_active_run(cancelled, &[], "", 0)?;
        {
            let mut db = store.db();
            db.execute_batch(
                "DROP INDEX task_successor;
                ALTER TABLE task_rounds DROP COLUMN continued_from;
                ALTER TABLE run_checkpoints DROP COLUMN context_end;
                ALTER TABLE run_checkpoints DROP COLUMN resume_position;
                PRAGMA user_version=17;",
            )?;
            crate::sqlite::migrations::apply(&mut db, "test")?;
            crate::sqlite::migrations::apply(&mut db, "test")?;
        }
        let rows = store.paused_questions(chat, 0, None)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, 4);
        assert!(store.paused_questions(chat, 0, Some(4))?.is_empty());
        assert_eq!(store.paused_questions(chat, 4, None)?.len(), 1);
        assert_eq!(rows[0].1["content"], "original");
        assert!(!rows[0].1.to_string().contains("unsubmitted draft"));
        assert_eq!(store.restore_exchange(previous)?.messages, vec![private]);
        assert!(store.resume_payload(chat, previous)?.is_some());
        let next = start(&store, chat, "ready", "full")?;
        let choices = store.continuation_options(next, scope)?;
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["run_id"], previous);
        assert!(!choices[0].to_string().contains("unsubmitted draft"));
        Ok(())
    }

    #[test]
    fn linkage_rechecks_scope_and_status_then_inherits_user_and_supervisor_limits() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let other = store.create(1, None)?.id;
        let old = start(&store, chat, "original", "manual")?;
        store.append_steering(old, 0, None, "supplement", &[])?;
        store.supervisor_record(
            old,
            &json!({"state":{"limit":"read_only","limit_reason":"review"}}),
            &json!({"event":"dialogue","action":"pause","message":"migrate"}),
        )?;
        store.set_run_status(old, "paused", None, &[])?;
        let unrelated = start(&store, other, "unrelated", "full")?;
        assert!(store.continuation_options(unrelated, scope)?.is_empty());
        assert!(
            store
                .continue_task(unrelated, old, "scope", scope)?
                .is_none()
        );
        let next = start(&store, chat, "new", "full")?;
        let choices = store.continuation_options(next, scope)?;
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["paused_for"], "migrate");
        let changed = |_| "other source".to_owned();
        assert!(store.continuation_options(next, changed)?.is_empty());
        assert!(store.continue_task(next, old, "scope", changed)?.is_none());
        assert!(store.continue_task(next, old, "other", scope)?.is_none());
        store.set_run_status(old, "cancelled", None, &[])?;
        assert!(store.continue_task(next, old, "scope", scope)?.is_none());
        store.set_run_status(old, "paused", None, &[])?;
        let linked = store.continue_task(next, old, "scope", scope)?.unwrap();
        assert_eq!(linked.context.round, 2);
        assert_eq!(linked.context.goal, "original\nsupplement\nnew");
        assert_eq!(linked.mode, Some("manual"));
        assert_eq!(linked.limit.as_deref(), Some("read_only"));
        assert_eq!(linked.reason.as_deref(), Some("review"));
        assert_eq!(
            store.supervisor_state(next)?.unwrap()["state"]["limit"],
            "read_only"
        );
        assert!(store.continue_task(next, old, "scope", scope)?.is_none());
        assert!(store.resume_payload(chat, old)?.is_none());
        store.set_run_status(next, "paused", None, &[])?;
        assert_eq!(
            store.resume_payload(chat, next)?.unwrap()["permission_mode"],
            "manual"
        );
        let again = start(&store, chat, "another", "full")?;
        let choices = store.continuation_options(again, scope)?;
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["run_id"], next);
        Ok(())
    }

    #[test]
    fn unknown_result_and_excessive_total_goal_cannot_be_selected() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let old = start(&store, chat, "original", "full")?;
        let step = store.record_step(crate::sqlite::StepStart {
            run: old,
            agent: 1,
            kind: crate::sqlite::StepKind::Tool,
            name: "write_file",
            call_id: Some("unknown"),
            worker: None,
            detail: None,
            argument_digest: None,
        })?;
        store.update_step(step, "unknown", None)?;
        store.set_run_status(old, "paused", None, &[])?;
        let too_long = start(
            &store,
            chat,
            &"x".repeat(super::super::TASK_GOAL_BYTES),
            "full",
        )?;
        let current = start(&store, chat, "now", "full")?;
        assert!(store.continuation_options(current, scope)?.is_empty());
        assert!(store.continue_task(current, old, "scope", scope)?.is_none());
        store.update_step(step, "completed", None)?;
        assert_eq!(store.continuation_options(current, scope)?.len(), 1);
        assert!(store.continuation_options(too_long, scope)?.is_empty());
        assert!(
            store
                .continue_task(too_long, old, "scope", scope)?
                .is_none()
        );
        assert_eq!(store.task_context(too_long, "scope")?.unwrap().round, 1);
        Ok(())
    }
}
