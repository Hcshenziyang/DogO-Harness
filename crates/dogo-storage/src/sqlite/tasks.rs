//! 用户指定或由调度者选择续办时创建新轮次。显式断点恢复保留原运行、回执和审批边界。
//! 目标与验收条件只从首轮请求读取，任务状态由最近运行派生，避免和队列维护两套状态。
mod continuation;
use super::SqliteStore;
pub use continuation::LinkedTask;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_rounds(
            run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
            task_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            ordinal INTEGER NOT NULL CHECK(ordinal>0),
            scope TEXT, supervisor_off TEXT, candidate TEXT, receipt TEXT,
            UNIQUE(task_id,ordinal));
         INSERT OR IGNORE INTO task_rounds(run_id,task_id,ordinal,scope)
            SELECT r.id,r.id,1,coalesce(c.scope,m.context_scope) FROM runs r
            JOIN run_requests q ON q.run_id=r.id
            LEFT JOIN run_checkpoints c ON c.run_id=r.id
            LEFT JOIN messages m ON m.conversation_id=r.conversation_id AND m.position=r.message_position
            WHERE NOT r.detached;
         UPDATE supervisor_states SET state=json_set(state,
            '$.state.critical',json(CASE WHEN json_extract(state,'$.state.tools_used') THEN 'true' ELSE 'false' END),
            '$.state.uncertain',json('false'),'$.state.observed',json('[]'))
         WHERE json_type(state,'$.state')='object' AND json_type(state,'$.state.critical') IS NULL
         AND run_id IN (SELECT id FROM runs WHERE status NOT IN ('succeeded') AND NOT detached);
         UPDATE task_rounds SET receipt=json_object('version',json_extract(s.state,'$.policy.version'),
             'limit',json_extract(s.state,'$.state.limit'),'decisions',json_extract(s.state,'$.state.decisions'))
         FROM supervisor_states s WHERE s.run_id=task_rounds.run_id AND receipt IS NULL;",
    )
}

const TASK_GOAL_BYTES: usize = 48 * 1024;

// 每条历史目标与补充都会追加一次换行，和 task_context 的实际组装方式一致。
// 只在明确续办时计算。进度轮询和历史翻页不读取前几轮正文。
fn remaining_goal_bytes(db: &Connection, task: i64) -> Result<usize> {
    let used = db
        .prepare_cached(
            "SELECT coalesce(sum(bytes),0) FROM (
           SELECT octet_length(r.input)+1 AS bytes FROM task_rounds t
             JOIN runs r ON r.id=t.run_id WHERE t.task_id=?1
           UNION ALL
           SELECT octet_length(s.message)+1 FROM task_rounds t
             JOIN run_steering s ON s.run_id=t.run_id
             LEFT JOIN run_discussions d ON d.run_id=s.run_id AND d.ordinal=s.ordinal
             WHERE t.task_id=?1 AND d.id IS NULL
        )",
        )?
        .query_row([task], |row| row.get::<_, i64>(0))? as usize;
    Ok(TASK_GOAL_BYTES.saturating_sub(used))
}

pub struct Continuation {
    pub scope: String,
    pub mode: Option<String>,
}
pub struct TaskContext {
    pub goal: String,
    pub acceptance: Option<String>,
    pub round: i64,
}

// 只有同一会话当前最后一次成功的普通交付可直接继续。停止、失败和未知结果走原有恢复核对。
fn previous(
    db: &Connection,
    chat: i64,
    task: i64,
    run: i64,
    before: Option<i64>,
) -> Result<Option<(i64, Continuation)>> {
    db.query_row(
        "SELECT t.ordinal, t.scope, q.resume_mode FROM task_rounds t
         JOIN runs r ON t.run_id=r.id JOIN run_requests q ON q.run_id=r.id
         JOIN runs root ON root.id=t.task_id
         WHERE t.task_id=?2 AND r.id=?3 AND r.conversation_id=?1 AND NOT r.detached
         AND root.conversation_id=?1 AND NOT root.detached AND r.status='succeeded' AND t.scope IS NOT NULL
         AND NOT EXISTS(SELECT 1 FROM session_deliveries WHERE run=r.id)
         AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=r.id AND status='unknown')
         AND r.id=(SELECT max(id) FROM runs WHERE conversation_id=?1 AND (?4 IS NULL OR id<?4))",
         params![chat,task,run,before], |r|Ok((r.get(0)?,Continuation{scope:r.get(1)?,mode:r.get(2)?}))
    ).optional()
}

pub(super) fn attach(db: &Connection, chat: i64, run: i64, request: &Value) -> Result<()> {
    let (root, ordinal) = match (
        request["task_id"].as_i64(),
        request["previous_run"].as_i64(),
    ) {
        (None, None) => (run, 1),
        (Some(task), Some(last)) => {
            let (prior, _) =
                previous(db, chat, task, last, Some(run))?.ok_or(rusqlite::Error::InvalidQuery)?;
            let bytes = db.query_row(
                "SELECT octet_length(input) FROM runs WHERE id=?",
                [run],
                |r| r.get::<_, i64>(0),
            )? as usize;
            if bytes > remaining_goal_bytes(db, task)? {
                return Err(rusqlite::Error::InvalidQuery);
            }
            (task, prior + 1)
        }
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    db.execute(
        "INSERT INTO task_rounds(run_id,task_id,ordinal) VALUES(?,?,?)",
        params![run, root, ordinal],
    )?;
    Ok(())
}

impl SqliteStore {
    pub fn continuation(
        &self,
        chat: i64,
        task: i64,
        last: i64,
    ) -> Result<Option<(Continuation, usize)>> {
        let db = self.db();
        let Some((_, prior)) = previous(&db, chat, task, last, None)? else {
            return Ok(None);
        };
        Ok(Some((prior, remaining_goal_bytes(&db, task)?)))
    }

    /// 启动、恢复时用最终生效的模型、连接和工作目录重验。跨轮仅传用户明确写下的目标与补充。
    pub fn task_context(&self, run: i64, scope: &str) -> Result<Option<TaskContext>> {
        let db = self.db();
        Self::context_in(&db, run, scope)
    }

    fn context_in(db: &Connection, run: i64, scope: &str) -> Result<Option<TaskContext>> {
        let row = db.query_row("SELECT t.task_id,t.ordinal,r.input,json_extract(q.payload,'$.acceptance')
            FROM task_rounds t JOIN runs r ON r.id=t.run_id JOIN run_requests q ON q.run_id=t.task_id
            WHERE t.run_id=?1 AND NOT r.detached AND (t.scope IS NULL OR t.scope=?2)
            AND NOT EXISTS (SELECT 1 FROM task_rounds p JOIN runs pr ON pr.id=p.run_id
                WHERE p.task_id=t.task_id AND p.ordinal<t.ordinal
                AND (pr.detached OR pr.conversation_id<>r.conversation_id OR
                    (p.scope IS NOT ?2 AND NOT EXISTS (
                        SELECT 1 FROM task_rounds link WHERE link.task_id=t.task_id
                        AND link.ordinal>p.ordinal AND link.ordinal<=t.ordinal
                        AND link.continued_from IS NOT NULL AND link.scope=?2))))",
            params![run,scope], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?))).optional()?;
        let Some((task, round, input, acceptance)) = row else {
            return Ok(None);
        };
        let mut goal = String::new();
        if round > 1 {
            let mut q = db.prepare(
                "SELECT r.input,t.ordinal,-1 FROM task_rounds t JOIN runs r ON r.id=t.run_id
                  WHERE t.task_id=?1 AND t.ordinal<?2
                 UNION ALL SELECT s.message,t.ordinal,s.ordinal FROM run_steering s
                   JOIN task_rounds t ON s.run_id=t.run_id
                   LEFT JOIN run_discussions d ON d.run_id=s.run_id AND d.ordinal=s.ordinal
                   WHERE t.task_id=?1 AND t.ordinal<?2 AND d.id IS NULL
                 ORDER BY 2,3",
            )?;
            for line in q.query_map(params![task, round], |r| r.get::<_, String>(0))? {
                goal.push_str(&line?);
                goal.push('\n');
                if goal.len() + input.len() > TASK_GOAL_BYTES {
                    return Ok(None);
                }
            }
        }
        goal.push_str(&input);
        db.execute(
            "UPDATE task_rounds SET scope=? WHERE run_id=? AND scope IS NULL",
            params![scope, run],
        )?;
        Ok(Some(TaskContext {
            goal,
            round,
            acceptance,
        }))
    }

    /// 跨轮仅继承策略与调度限制。旧反馈、待处理分工、挂起指令和验证结果不能代替新一轮事实。
    pub fn task_inheritance(&self, run: i64) -> Result<Option<Value>> {
        self.db().query_row(
            "SELECT json_object('off',coalesce(t.supervisor_off,p.supervisor_off),
                'policy',json_extract(s.state,'$.policy'),'limit',json_extract(s.state,'$.state.limit'),
                'limit_reason',json_extract(s.state,'$.state.limit_reason'))
            FROM task_rounds t LEFT JOIN task_rounds p ON p.task_id=t.task_id AND p.ordinal=t.ordinal-1
            LEFT JOIN supervisor_states s ON s.run_id=p.run_id
            WHERE t.run_id=?1 AND (t.supervisor_off IS NOT NULL OR p.supervisor_off IS NOT NULL
                OR json_type(s.state,'$.policy')='object')",
            [run], |r| r.get(0)
        ).optional()
    }

    pub fn task_supervisor_off(&self, run: i64, reason: &str) -> Result<()> {
        self.db().execute(
            "UPDATE task_rounds SET supervisor_off=? WHERE run_id=?",
            params![reason, run],
        )?;
        Ok(())
    }

    pub fn latest_task(&self, chat: i64) -> Result<Option<Value>> {
        let db = self.db();
        let run = db.query_row(
            "SELECT max(id) FROM runs WHERE conversation_id=? AND NOT detached",
            [chat],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        match run {
            Some(id) => snapshot(&db, chat, id, None),
            None => Ok(None),
        }
    }
}

pub(super) fn effective(ceiling: Option<&str>, limit: Option<&str>) -> Option<&'static str> {
    let modes = ["read_only", "manual", "workspace", "full"];
    let rank = |v| modes.iter().position(|s| Some(*s) == v);
    let user = rank(ceiling);
    match rank(limit) {
        Some(n) if user.is_none() && n > 1 => None,
        Some(n) => Some(modes[user.unwrap_or(1).min(n)]),
        None => user.map(|n| modes[n]),
    }
}

/// 执行者提交的私有成果和真正写入会话的公开答复分别判断。运行中轮询不解析整个工具断点。
/// 恢复时必须与调度循环一样核对提交代次，以及尚未被执行循环接收的用户补充。
fn delivery(
    db: &Connection,
    run: i64,
    status: &str,
) -> Result<(Option<&'static str>, Option<&'static str>, bool)> {
    let resumable = matches!(status, "failed" | "interrupted" | "paused" | "cancelled");
    let (published, submitted): (bool, bool) = db.prepare_cached(
        "SELECT CASE WHEN r.status='succeeded' THEN EXISTS(
            SELECT 1 FROM messages m WHERE m.conversation_id=r.conversation_id
            AND m.position=r.final_position AND m.agent_id=r.agent_id AND m.stopped_run IS NULL
            AND json_extract(m.payload,'$.role')='assistant'
            AND CASE json_type(m.payload,'$.content')
                 WHEN 'text' THEN json_extract(m.payload,'$.content')<>''
                 WHEN 'array' THEN EXISTS(
                      SELECT 1 FROM json_each(m.payload,'$.content') part
                      WHERE part.type='object' AND CASE json_extract(part.value,'$.type')
                         WHEN 'output_text' THEN json_extract(part.value,'$.text')<>''
                         WHEN 'refusal' THEN json_extract(part.value,'$.refusal')<>'' END)
                END) ELSE 0 END,
         CASE
           WHEN s.run_id IS NULL OR json_extract(s.state,'$.state.revision') IS NOT
                (SELECT count(*) FROM run_steering WHERE run_id=r.id) THEN 0
           WHEN ?2 THEN EXISTS(
                SELECT 1 FROM run_checkpoints c WHERE c.run_id=r.id
                AND json_extract(c.exchange,'$[#-1].type')='message'
                AND json_extract(c.exchange,'$[#-1].role')='assistant'
                AND json_type(c.exchange,'$[#-1].content')='text'
                AND json_extract(c.exchange,'$[#-1].content')<>''
                AND json_extract(c.exchange,'$[#-1].dogo_submission.revision')=json_extract(s.state,'$.state.revision')
                AND json_extract(c.exchange,'$[#-1].dogo_submission.generation')=json_extract(s.state,'$.state.handoff.generation'))
           ELSE json_type(s.state,'$.state.dialogue.submitted') IS 'true' END
         FROM runs r LEFT JOIN supervisor_states s ON s.run_id=r.id WHERE r.id=?1"
    )?.query_row(params![run,resumable], |row| Ok((row.get(0)?,row.get(1)?)))?;
    // save_turn 在写入公开消息的同一事务删除断点。没有有效稿件时，普通任务重试不能标为仅重试交付。
    let retryable = submitted
        && resumable
        && db
            .prepare_cached(
                "SELECT 1 FROM runs r JOIN run_checkpoints c ON c.run_id=r.id
         JOIN task_rounds t ON t.run_id=r.id AND t.scope=c.scope
         WHERE r.id=?1 AND NOT r.detached",
            )?
            .exists([run])?
        && super::recovery::can_resume(db, run)?;
    let phase = if published {
        Some("delivered")
    } else if !submitted {
        None
    } else if matches!(status, "failed" | "interrupted") {
        Some("failed")
    } else {
        Some("pending")
    };
    Ok((submitted.then_some("completed"), phase, retryable))
}

/// 仅供管理端展示。隐藏策略正文、私密反馈、工具原文和历史消息。
pub(super) fn snapshot(
    db: &Connection,
    chat: i64,
    run: i64,
    live: Option<&str>,
) -> Result<Option<Value>> {
    let mut query=db.prepare_cached(
        "SELECT t.task_id,t.ordinal,substr(root.input,1,200),json_extract(req.payload,'$.acceptance'),
            r.status,q.resume_mode,t.supervisor_off,t.candidate,
            EXISTS(SELECT 1 FROM session_deliveries WHERE run=r.id),
            json_extract(t.receipt,'$.version'),json_extract(t.receipt,'$.limit'),
            json_extract(t.receipt,'$.verification'),json_extract(t.receipt,'$.decisions'),
            r.id=(SELECT max(id) FROM runs WHERE conversation_id=?1),
            CASE WHEN r.status='paused' THEN
             (SELECT coalesce(nullif(json_extract(event,'$.message'),''),json_extract(event,'$.reason'))
              FROM supervisor_events WHERE run_id=r.id AND json_extract(event,'$.event') IN ('decision','dialogue')
              AND json_extract(event,'$.action')='pause'
              AND NOT EXISTS(SELECT 1 FROM run_steps next WHERE next.run_id=r.id AND next.id>json_extract(event,'$.step_cursor')
                             AND (next.kind='model' OR next.name='supervisor_dialogue'))
              ORDER BY id DESC LIMIT 1) END,
            t.scope IS NOT NULL,
            (SELECT json_extract(detail,'$.resources') FROM run_steps
             WHERE run_id=r.id AND kind='model' AND worker_step IS NULL AND json_valid(detail)
             ORDER BY id DESC LIMIT 1),
            json_extract(t.receipt,'$.limit_reason'), t.continued_from,
            (SELECT n.run_id FROM task_rounds n JOIN runs nr ON nr.id=n.run_id
              WHERE n.continued_from=r.id AND nr.conversation_id=r.conversation_id AND NOT nr.detached)
         FROM task_rounds t JOIN runs r ON r.id=t.run_id JOIN runs root ON root.id=t.task_id
         JOIN run_requests q ON q.run_id=r.id JOIN run_requests req ON req.run_id=root.id
         WHERE r.conversation_id=?1 AND r.id=?2 AND NOT r.detached AND NOT root.detached AND root.conversation_id=?1")?;
    query.query_row(params![chat,run], |r|{
        let root:i64=r.get(0)?;
        let status:String=r.get(4)?;
        let (execution_status,delivery_status,delivery_retryable)=delivery(db,run,&status)?;
        let automatic:bool=r.get(8)?;
        let saved:Option<String>=r.get(5)?;
        let mode=live.or(saved.as_deref());
        let off:Option<String>=r.get(6)?;
        let version:Option<String>=r.get(9)?;
        let limit:Option<String>=r.get(10)?;
        let verification:Option<Value>=r.get(11)?;
        let pause:Option<String>=r.get(14)?;
        let can_continue=status=="succeeded" && !automatic && r.get::<_,bool>(13)? && r.get::<_,bool>(15)?
            && previous(db,chat,root,run,None)?.is_some();
        let enabled=if version.is_some(){Some(true)}else{off.as_ref().map(|_|false)};
        let supervisor_reason:Option<String>=if limit.is_some(){r.get(17)?}else if version.is_none(){off}else{None};
        let experience=if version.is_some(){
            // 进度和历史翻页都会经过这里。未通过验收时无需扫描调度记录。
            let passed=verification.as_ref().is_some_and(|v|v["status"]=="passed");
            let (calls,after):(i64,bool)=db.prepare_cached(
                "SELECT (SELECT count(*) FROM model_usage m JOIN run_steps s ON m.step_id=s.id
                    WHERE s.run_id=?1 AND s.name NOT IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment') AND (s.name LIKE 'supervisor_%' OR s.name IN ('executor_verification','executor_stage')) AND s.kind='control'),
                 CASE WHEN ?2 THEN EXISTS(SELECT 1 FROM supervisor_events e WHERE e.run_id=?1 AND json_extract(event,'$.event') IN ('decision','dialogue')
                   AND (json_extract(event,'$.action') IN ('redirect','ask','review','assign','limit','restore','parallel','verify','replace')
                     OR json_extract(event,'$.groups_changed')=1)
                   AND e.id<(SELECT max(id) FROM supervisor_events WHERE run_id=?1 AND json_extract(event,'$.event')='verification'
                   AND json_extract(event,'$.status')='passed')) ELSE 0 END"
                )?.query_row(params![run,passed],|row|Ok((row.get(0)?,row.get(1)?)))?;
            Some(json!({"decisions":r.get::<_,Option<i64>>(12)?.unwrap_or(0),"extra_calls":calls,
             "verified_after_intervention":after,
             "candidate":r.get::<_,Option<String>>(7)?}))
        }else{None};
        Ok(json!({"id":root,"run":run,"round":r.get::<_,i64>(1)?,"goal":r.get::<_,String>(2)?,
            "continued_from":r.get::<_,Option<i64>>(18)?,"continued_by":r.get::<_,Option<i64>>(19)?,
            "execution_status":execution_status,"delivery_status":delivery_status,"delivery_retryable":delivery_retryable,
            "acceptance":r.get::<_,Option<String>>(3)?,"status":status,"automatic":automatic,"can_continue":can_continue,
            "permission_mode":mode,"effective_mode":effective(mode,limit.as_deref()),"limit":limit,
            "supervisor_enabled":enabled,"supervisor_reason":supervisor_reason,"policy_version":version,
            "verification":verification,"resources":r.get::<_,Option<Value>>(16)?,"pause_reason":pause,"experience":experience}))
    }).optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::TurnMessages;
    use crate::sqlite::{StepKind, StepStart};
    use std::path::Path;

    fn fixture() -> Result<(SqliteStore, i64, i64)> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "question", &json!({}))?;
        store.task_context(run, "scope")?.unwrap();
        store.open_checkpoint(run, "scope", 0)?;
        store.set_run_status(run, "running", None, &[])?;
        Ok((store, chat, run))
    }

    fn submit(store: &SqliteStore, run: i64, revision: i64, generation: i64) -> Result<()> {
        store.checkpoint(
            run,
            &[json!({
                "type":"message","role":"assistant","content":"private result",
                "dogo_submission":{"revision":revision,"generation":generation}
            })],
        )
    }

    #[test]
    fn only_the_current_submission_can_retry_delivery() -> Result<()> {
        let (store, chat, run) = fixture()?;
        let task = || store.latest_task(chat).map(Option::unwrap);
        let mut state = json!({"state":{"revision":0,"handoff":{"generation":1},"dialogue":{}}});
        store.supervisor_record(run, &state, &Value::Null)?;
        store.set_run_status(run, "failed", None, &[])?;
        assert!(task()?["delivery_status"].is_null());
        assert_eq!(task()?["delivery_retryable"], false);
        submit(&store, run, 0, 1)?;
        let failed = task()?;
        assert_eq!(failed["execution_status"], "completed");
        assert_eq!(failed["delivery_status"], "failed");
        assert_eq!(failed["delivery_retryable"], true);
        assert!(!failed.to_string().contains("private result"));
        store.append_steering(run, 1, None, "change", &[])?;
        assert!(task()?["execution_status"].is_null());
        state["state"]["revision"] = json!(1);
        store.supervisor_record(run, &state, &Value::Null)?;
        assert_eq!(task()?["delivery_retryable"], false);
        submit(&store, run, 1, 1)?;
        assert_eq!(task()?["delivery_retryable"], true);
        state["state"]["handoff"]["generation"] = json!(2);
        store.supervisor_record(run, &state, &Value::Null)?;
        assert!(task()?["execution_status"].is_null());
        assert_eq!(task()?["delivery_retryable"], false);
        submit(&store, run, 1, 2)?;
        store.set_run_status(run, "paused", None, &[])?;
        assert_eq!(task()?["delivery_status"], "pending");
        assert_eq!(task()?["delivery_retryable"], true);
        let step = store.record_step(StepStart {
            run,
            agent: 1,
            kind: StepKind::Tool,
            name: "write_file",
            call_id: None,
            detail: None,
            worker: None,
            argument_digest: None,
        })?;
        store.update_step(step, "unknown", None)?;
        assert_eq!(task()?["delivery_retryable"], false);
        store.update_step(step, "completed", None)?;
        store.test_connection().execute(
            "UPDATE run_checkpoints SET position=1 WHERE run_id=?",
            [run],
        )?;
        assert_eq!(task()?["delivery_retryable"], false);
        Ok(())
    }

    #[test]
    fn successful_delivery_comes_from_the_published_message_after_checkpoint_cleanup() -> Result<()>
    {
        for submitted in [false, true] {
            let (store, chat, run) = fixture()?;
            let state = json!({"state":{"revision":0,"dialogue":{"submitted":submitted}}});
            store.supervisor_record(run, &state, &Value::Null)?;
            if submitted {
                submit(&store, run, 0, 0)?;
                let active = store.latest_task(chat)?.unwrap();
                assert_eq!(active["delivery_status"], "pending");
                assert_eq!(active["delivery_retryable"], false);
            }
            let (_, checkpoint) = store.read_messages(chat)?;
            let messages = [
                json!({"role":"user","content":"question"}),
                json!({"role":"assistant","content":"published"}),
            ];
            store.save_turn(
                TurnMessages {
                    conversation_id: chat,
                    messages: &messages,
                },
                checkpoint,
                1,
                run,
            )?;
            let task = store.latest_task(chat)?.unwrap();
            assert_eq!(
                task["execution_status"],
                json!(submitted.then_some("completed"))
            );
            assert_eq!(task["delivery_status"], "delivered");
            assert_eq!(task["delivery_retryable"], false);
            store
                .test_connection()
                .execute("UPDATE runs SET final_position=0 WHERE id=?", [run])?;
            assert_ne!(
                store.latest_task(chat)?.unwrap()["delivery_status"],
                "delivered"
            );
        }
        Ok(())
    }
}
