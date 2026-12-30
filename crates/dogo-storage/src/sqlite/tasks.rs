//! 主任务由用户明确建立。每次继续都创建独立运行，暂停恢复则保留原运行、回执和审批边界。
//! 目标与验收条件只从首轮请求读取，任务状态由最近运行派生，避免和队列维护两套状态。
use super::SqliteStore;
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
             JOIN run_steering s ON s.run_id=t.run_id WHERE t.task_id=?1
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
        let row = db.query_row("SELECT t.task_id,t.ordinal,r.input,json_extract(q.payload,'$.acceptance')
            FROM task_rounds t JOIN runs r ON r.id=t.run_id JOIN run_requests q ON q.run_id=t.task_id
            WHERE t.run_id=?1 AND NOT r.detached AND (t.scope IS NULL OR t.scope=?2)
            AND NOT EXISTS (SELECT 1 FROM task_rounds p JOIN runs pr ON pr.id=p.run_id
                WHERE p.task_id=t.task_id AND p.ordinal<t.ordinal
                AND (p.scope IS NOT ?2 OR pr.detached OR pr.conversation_id<>r.conversation_id))",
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
                   JOIN task_rounds t ON s.run_id=t.run_id WHERE t.task_id=?1 AND t.ordinal<?2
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
            json_extract(t.receipt,'$.limit_reason')
         FROM task_rounds t JOIN runs r ON r.id=t.run_id JOIN runs root ON root.id=t.task_id
         JOIN run_requests q ON q.run_id=r.id JOIN run_requests req ON req.run_id=root.id
         WHERE r.conversation_id=?1 AND r.id=?2 AND NOT r.detached AND NOT root.detached AND root.conversation_id=?1")?;
    query.query_row(params![chat,run], |r|{
        let root:i64=r.get(0)?;
        let status:String=r.get(4)?;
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
            "acceptance":r.get::<_,Option<String>>(3)?,"status":status,"automatic":automatic,"can_continue":can_continue,
            "permission_mode":mode,"effective_mode":effective(mode,limit.as_deref()),"limit":limit,
            "supervisor_enabled":enabled,"supervisor_reason":supervisor_reason,"policy_version":version,
            "verification":verification,"resources":r.get::<_,Option<Value>>(16)?,"pause_reason":pause,"experience":experience}))
    }).optional()
}
