use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub struct StepStart<'a> {
    pub run: i64,
    pub agent: i64,
    pub kind: StepKind,
    pub name: &'a str,
    pub call_id: Option<&'a str>,
    pub detail: Option<&'a str>,
    pub worker: Option<i64>,
    pub argument_digest: Option<&'a [u8]>,
}

/// 存储只关心事件分类和初始状态，不根据工具名猜测是否需要审批。
#[derive(Clone, Copy)]
pub enum StepKind {
    Plan,
    Tool,
    Approval,
    Model,
    Control,
    Review,
    Question,
    Check,
    Merge,
}
impl StepKind {
    fn label(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Tool | Self::Approval => "tool",
            Self::Model => "model",
            Self::Control => "control",
            Self::Review => "review",
            Self::Question => "question",
            Self::Check => "check",
            Self::Merge => "merge",
        }
    }
}

/// 崩溃恢复与主动停止共用规则。未知的外部操作可能已有副作用，不能自动重放。
fn interrupt_steps(db: &Connection, run: Option<i64>, read_only: &[&str]) -> Result<()> {
    db.execute(
        "UPDATE run_steps SET status=CASE
            WHEN status='awaiting_approval' THEN 'not_executed'
            WHEN kind='tool' AND name NOT IN (SELECT value FROM json_each(?2)) THEN 'unknown'
            ELSE 'interrupted' END
         WHERE (?1 IS NULL OR run_id=?1) AND status IN ('started','awaiting_approval')",
        params![run, json!(read_only)],
    )?;
    Ok(())
}

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS runs (
        id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        agent_id INTEGER NOT NULL, workspace_id INTEGER, input TEXT NOT NULL, status TEXT NOT NULL,
        pause_requested INTEGER NOT NULL DEFAULT 0,
        error TEXT, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
        CREATE INDEX IF NOT EXISTS runs_history ON runs(conversation_id,id);
        CREATE INDEX IF NOT EXISTS runs_status ON runs(status,id);
        CREATE TABLE IF NOT EXISTS run_requests (
            run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
            conversation_id INTEGER NOT NULL, request_id TEXT, payload TEXT NOT NULL,
            UNIQUE(conversation_id,request_id));
        CREATE TABLE IF NOT EXISTS conversation_images (
            conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            digest TEXT NOT NULL, body BLOB NOT NULL, PRIMARY KEY(conversation_id,digest));
        CREATE TABLE IF NOT EXISTS file_changes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            path TEXT NOT NULL, before TEXT, after TEXT, current_body TEXT, selection TEXT,
            revision INTEGER NOT NULL DEFAULT 1, origin TEXT NOT NULL,
            UNIQUE(run_id,path));
        CREATE TABLE IF NOT EXISTS run_steps (
        id INTEGER PRIMARY KEY, run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
        agent_id INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, status TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS workflow_proposals (
            id INTEGER PRIMARY KEY, step_id INTEGER NOT NULL REFERENCES run_steps(id) ON DELETE CASCADE,
            path TEXT NOT NULL, base TEXT, proposed TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS proposal_steps ON workflow_proposals(step_id);
        CREATE TABLE IF NOT EXISTS model_usage(
            step_id INTEGER PRIMARY KEY REFERENCES run_steps(id) ON DELETE CASCADE,
            provider TEXT,model TEXT NOT NULL,meter TEXT NOT NULL,month TEXT NOT NULL DEFAULT (strftime('%Y-%m','now')));
        CREATE INDEX IF NOT EXISTS usage_month ON model_usage(month);
        CREATE INDEX IF NOT EXISTS steps_history ON run_steps(run_id,id);")?;
    if !db.column_exists(None, "runs", "detached")? {
        db.execute_batch("ALTER TABLE runs ADD COLUMN detached INTEGER NOT NULL DEFAULT 0")?;
    }
    if !db.column_exists(None, "runs", "pause_requested")? {
        db.execute_batch(
            "ALTER TABLE runs ADD COLUMN pause_requested INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !db.column_exists(None, "workflow_proposals", "deleted")? {
        db.execute_batch(
            "ALTER TABLE workflow_proposals ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    if !db.column_exists(None, "file_changes", "selection")? {
        db.execute_batch("ALTER TABLE file_changes ADD COLUMN selection TEXT;")?;
    }
    for column in ["call_id", "detail", "result"] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('run_steps') WHERE name=?1)",
            [column],
            |r| r.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!("ALTER TABLE run_steps ADD COLUMN {column} TEXT;"))?;
        }
    }
    if !db.column_exists(None, "run_steps", "argument_digest")? {
        db.execute_batch("ALTER TABLE run_steps ADD COLUMN argument_digest BLOB")?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS run_steps_retry ON run_steps(name,argument_digest,id)
         WHERE argument_digest IS NOT NULL",
    )?;
    if !db.column_exists(None, "run_steps", "worker_step")? {
        db.execute_batch("ALTER TABLE run_steps ADD COLUMN worker_step INTEGER")?;
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS run_worker_steps ON run_steps(worker_step,id)")?;
    Ok(())
}

impl SqliteStore {
    pub fn add_usage(&self, step: i64, provider: &str, model: &str, meter: &Value) -> Result<()> {
        self.db().execute(
            "INSERT INTO model_usage(step_id,provider,model,meter) VALUES(?,?,?,?)",
            params![step, provider, model, meter],
        )?;
        Ok(())
    }

    pub fn usage(&self) -> Result<Value> {
        let db = self.db();
        let mut stmt=db.prepare("SELECT provider,model,count(*),sum(json_extract(meter,'$.tokens')),sum(json_extract(meter,'$.estimated')),sum(json_extract(meter,'$.usd'))
          FROM model_usage WHERE month=strftime('%Y-%m','now') GROUP BY provider,model ORDER BY 4 DESC")?;
        let records=stmt.query_map([],|r|Ok(json!({"provider":r.get::<_,String>(0)?,"model":r.get::<_,String>(1)?,"requests":r.get::<_,i64>(2)?,
            "tokens":r.get::<_,i64>(3)?,"estimated":r.get::<_,i64>(4)?,"usd":r.get::<_,Option<f64>>(5)?})))?.collect::<Result<Vec<_>>>()?;
        Ok(json!({"usage":records}))
    }

    pub fn admission(&self, conversation: i64, key: &str) -> Result<Option<(i64, Value)>> {
        self.db()
            .query_row(
                "SELECT run_id,payload FROM run_requests WHERE conversation_id=? AND request_id=?",
                params![conversation, key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
    }

    pub fn create_run(
        &self,
        conversation: i64,
        agent: i64,
        workspace: Option<i64>,
        input: &str,
        request: &Value,
    ) -> Result<i64> {
        self.create_run_with_images(conversation, agent, workspace, input, request, &[])
    }

    pub fn image(&self, conversation: i64, digest: &str) -> Result<Vec<u8>> {
        self.db().query_row(
            "SELECT body FROM conversation_images WHERE conversation_id=? AND digest=?",
            params![conversation, digest],
            |r| r.get(0),
        )
    }

    /// 图片和受理记录同事务写入。请求、历史、断点只保存会话内的摘要引用。
    pub fn create_run_with_images(
        &self,
        conversation: i64,
        agent: i64,
        workspace: Option<i64>,
        input: &str,
        request: &Value,
        images: &[(String, Vec<u8>)],
    ) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for (digest, bytes) in images {
            tx.execute(
                "INSERT INTO conversation_images VALUES(?,?,?) ON CONFLICT DO NOTHING",
                params![conversation, digest, bytes],
            )?;
        }
        let run = Self::insert_run(&tx, conversation, agent, workspace, input, request)?;
        super::assistance::insert(&tx, run, Some(0), None, None, &request["assistance"])?;
        tx.commit()?;
        Ok(run)
    }
    pub(super) fn insert_run(
        tx: &Connection,
        conversation: i64,
        agent: i64,
        workspace: Option<i64>,
        input: &str,
        request: &Value,
    ) -> Result<i64> {
        let run: i64 = tx.query_row(
            "INSERT INTO runs(conversation_id,agent_id,workspace_id,input,status)
            SELECT ?1,id,?3,?4,'queued' FROM agents WHERE id=?2 AND deleted=0 RETURNING id",
            params![conversation, agent, workspace, input],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO run_requests(run_id,conversation_id,request_id,payload) VALUES(?,?,?,?)",
            params![run, conversation, request["request_id"].as_str(), request],
        )?;
        Ok(run)
    }
    pub fn interrupt_abandoned_runs(&self, read_only: &[&str]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        interrupt_steps(&tx, None, read_only)?;
        tx.execute("UPDATE run_assistance SET status='interrupted',error='服务已退出，协助中断' WHERE status IN ('running','queued')",[])?;
        tx.execute(
            "UPDATE runs SET status='interrupted', error='上次服务已退出，任务未重放'
            WHERE status IN ('running','queued','stopping')",
            [],
        )?;
        super::transcript::archive_missing(&tx)?;
        tx.commit()
    }

    pub fn set_run_status(
        &self,
        run: i64,
        status: &str,
        error: Option<&str>,
        read_only: &[&str],
    ) -> Result<()> {
        self.finish_status(run, status, error, read_only, None)
    }

    /// 撤回排队项仍只改状态。正在执行的回合连同可见快照一起提交。
    pub fn stop_active_run(
        &self,
        run: i64,
        read_only: &[&str],
        partial: &str,
        applied: usize,
    ) -> Result<()> {
        self.finish_status(run, "cancelled", None, read_only, Some((partial, applied)))
    }

    pub fn fail_active_run(
        &self,
        run: i64,
        reason: &str,
        read_only: &[&str],
        partial: &str,
    ) -> Result<()> {
        self.finish_status(run, "failed", Some(reason), read_only, Some((partial, 0)))
    }

    fn finish_status(
        &self,
        run: i64,
        status: &str,
        error: Option<&str>,
        read_only: &[&str],
        stopped: Option<(&str, usize)>,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if matches!(status, "cancelled" | "failed" | "paused") {
            super::assistance::interrupt(&tx, run, "主任务已停止或暂停")?;
            tx.execute("UPDATE node_attempts SET status='interrupted',finished=CURRENT_TIMESTAMP WHERE run_id=? AND status='running'",[run])?;
            tx.execute("UPDATE task_nodes SET status='interrupted',reason='父任务中断' WHERE run_id=? AND status='running'",[run])?;
            interrupt_steps(&tx, Some(run), read_only)?;
        }
        tx.execute(
            "UPDATE runs SET status=?2,error=?3 WHERE id=?1",
            params![run, status, error],
        )?;
        if status == "failed" {
            tx.execute("INSERT INTO run_failures(run_id,position,error,partial)
                SELECT id,(SELECT count(*) FROM messages WHERE conversation_id=r.conversation_id),?,?
                FROM runs r WHERE id=?", params![error.unwrap_or("任务失败"),stopped.map_or("",|p|p.0),run])?;
        } else if let Some((partial, applied)) = stopped {
            super::conversations::save_stopped(&tx, run, partial, applied)?;
        }
        tx.commit()
    }
    pub fn record_step(&self, step: StepStart<'_>) -> Result<i64> {
        let StepStart {
            run,
            agent,
            kind,
            name,
            call_id,
            detail,
            worker,
            argument_digest,
        } = step;
        let initial = if matches!(kind, StepKind::Approval) {
            "awaiting_approval"
        } else {
            "started"
        };
        self.db().query_row(
            "INSERT INTO run_steps(run_id,agent_id,kind,name,status,call_id,detail,created_ms,started_ms,worker_step,argument_digest)
             VALUES (?1,?2,?3,?4,?5,?6,?7,unixepoch('subsec')*1000,
                CASE WHEN ?5='started' THEN unixepoch('subsec')*1000 END,?8,?9) RETURNING id",
            params![run,agent,kind.label(),name,initial,call_id,detail,worker,argument_digest],|row|row.get(0))
    }
    /// 审批等待期间中断应标为未执行。批准后才进入可能产生副作用的阶段。
    pub fn start_approved_tool(
        &self,
        step: i64,
        automatic: bool,
        scope: &str,
        isolated: Option<bool>,
    ) -> Result<()> {
        let mut approval = json!({
            "approval": if automatic { "automatic" } else { "manual" },
            "scope": scope,
        });
        if let Some(isolated) = isolated {
            approval["isolated"] = json!(isolated);
        }
        self.db().query_row(
            "UPDATE run_steps SET status='started',started_ms=unixepoch('subsec')*1000,
                detail=json_patch(coalesce(detail,'{}'),?2)
             WHERE id=?1 AND status='awaiting_approval' RETURNING id",
            params![step, approval],
            |_| Ok(()),
        )
    }

    /// 每次失败即时追加，后续调用成功、取消或崩溃都不会覆盖前一次尝试的原因。
    pub fn record_attempt_error(&self, step: i64, diagnostic: &Value) -> Result<()> {
        self.db().query_row(
            "UPDATE run_steps SET detail = json_insert(coalesce(detail,'{}'),
                '$.attempt_errors',json('[]'),'$.attempt_errors[#]',json(?2))
             WHERE id=?1 RETURNING id",
            params![step, diagnostic],
            |_| Ok(()),
        )
    }

    pub fn update_step(&self, step: i64, status: &str, result: Option<&str>) -> Result<()> {
        self.db().query_row(
            "UPDATE run_steps SET status=?2,result=?3,finished_ms=unixepoch('subsec')*1000
             WHERE id=?1 RETURNING id",
            params![step, status, result],
            |_| Ok(()),
        )
    }
    pub fn save_proposals(
        &self,
        step: i64,
        batch: &crate::workspace::WorkspaceBatch,
        changes: &[crate::workspace::Proposal],
    ) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        for change in changes {
            tx.execute(
                "INSERT INTO workflow_proposals(step_id,path,base,proposed,deleted) VALUES(?1,?2,?3,?4,?5)",
                params![
                    step,
                    change.path.to_string_lossy(),
                    batch.base(&change.path),
                    change.content.as_deref().unwrap_or_default(), change.content.is_none()
                ],
            )?;
        }
        tx.commit()
    }

    pub fn record_batch(&self, run: i64, changes: &[crate::workspace::Delta]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for delta in changes {
            Self::journal(&tx, run, delta, "tool")?;
        }
        tx.commit()
    }
    pub fn record_change(&self, run: i64, change: &crate::workspace::Delta) -> Result<()> {
        Self::journal(&self.db(), run, change, "direct")
    }

    pub(super) fn journal(
        db: &Connection,
        run: i64,
        change: &crate::workspace::Delta,
        origin: &str,
    ) -> Result<()> {
        // A later edit may incorporate a human save. Undo must stop at that save.
        db.execute("INSERT INTO file_changes(run_id,path,before,after,current_body,origin)
            VALUES (?1,?2,?3,?4,?4,?5) ON CONFLICT(run_id,path) DO UPDATE SET
            before=CASE WHEN current_body IS excluded.before THEN before ELSE excluded.before END,
            after=excluded.after,current_body=excluded.after,selection=NULL,revision=revision+1,origin=excluded.origin",
            params![run,change.path,change.before,change.after,origin])?;
        Ok(())
    }

    pub fn proposals(
        &self,
        conversation: i64,
        run: i64,
        proposal: Option<i64>,
    ) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare("SELECT p.id,p.path,s.agent_id,CASE WHEN json_valid(s.detail) THEN coalesce(json_extract(s.detail,'$.stage'),0) ELSE 0 END,
            CASE WHEN ?3 IS NOT NULL THEN p.base END, CASE WHEN ?3 IS NOT NULL AND p.deleted=0 THEN p.proposed END,
            CASE WHEN s.name='workflow_stage' THEN json_extract(s.detail,'$.agent') END
            FROM workflow_proposals p JOIN run_steps s ON s.id=p.step_id JOIN runs r ON r.id=s.run_id
            WHERE r.conversation_id=?1 AND r.id=?2 AND (?3 IS NULL OR p.id=?3) ORDER BY s.id,p.id")?;
        query.query_map(params![conversation,run,proposal], |r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"path":r.get::<_,String>(1)?,"agent_id":r.get::<_,i64>(2)?,
            "stage":r.get::<_,i64>(3)?,"base":r.get::<_,Option<String>>(4)?,"proposed":r.get::<_,Option<String>>(5)?,
            "worker_name":r.get::<_,Option<String>>(6)?
        })))?.collect()
    }

    /// Only active runs, without full histories, model input or command output.
    pub fn activity(&self) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare(
            "SELECT r.id,r.conversation_id,r.status,coalesce(c.title,substr(r.input,1,60)),
              c.default_agent_id,c.project_id,coalesce(s.agent_id,r.agent_id),s.kind,s.name,
              EXISTS(SELECT 1 FROM run_steps p WHERE p.run_id=r.id AND p.status='awaiting_approval'),
              (SELECT json_extract(stage.detail,'$.stage') FROM run_steps stage WHERE stage.run_id=r.id
               AND stage.name='workflow_stage' AND stage.kind='tool' AND stage.status='started' ORDER BY stage.id DESC LIMIT 1),
              (SELECT json_group_array(stage.agent_id) FROM run_steps stage WHERE stage.run_id=r.id
               AND stage.name='workflow_stage' AND stage.kind='tool' AND stage.status='started'),
              (SELECT count(*) FROM task_nodes n WHERE n.run_id=r.id),
              (SELECT count(*) FROM task_nodes n WHERE n.run_id=r.id AND n.status='completed'),
              EXISTS(SELECT 1 FROM task_nodes n WHERE n.run_id=r.id AND n.question IS NOT NULL)
             FROM runs r JOIN conversations c ON c.id=r.conversation_id
             LEFT JOIN run_steps s ON s.id=(SELECT max(last.id) FROM run_steps last WHERE last.run_id=r.id)
             WHERE r.status IN ('running','stopping','queued') ORDER BY r.id")?;
        query.query_map([],|row|Ok(json!({
            "id":row.get::<_,i64>(0)?, "status":row.get::<_,String>(2)?,
            "chat":{"id":row.get::<_,i64>(1)?,"title":row.get::<_,String>(3)?,
                    "default_agent_id":row.get::<_,i64>(4)?,"project_id":row.get::<_,Option<i64>>(5)?},
            "agent_id":row.get::<_,i64>(6)?, "kind":row.get::<_,Option<String>>(7)?,
            "name":row.get::<_,Option<String>>(8)?, "pending":row.get::<_,bool>(9)?,
            "stage":row.get::<_,Option<i64>>(10)?, "participants":row.get::<_,Value>(11)?,
            "total":row.get::<_,i64>(12)?, "done":row.get::<_,i64>(13)?, "question":row.get::<_,bool>(14)?
        })))?.collect()
    }

    /// 单人会话也可暂停。仅在当前最新任务仍暂停时展示，避免恢复旧请求覆盖后续对话。
    pub fn paused_turn(&self, chat: i64) -> Result<Option<Value>> {
        self.db().query_row(
            "SELECT id,input,(SELECT json_extract(payload,'$.images') FROM run_requests WHERE run_id=r.id),
             EXISTS(SELECT 1 FROM run_steps s WHERE s.run_id=r.id AND s.status='unknown')
             ,(SELECT name='loop_pause' FROM run_steps WHERE run_id=r.id ORDER BY id DESC LIMIT 1)
             FROM runs r WHERE id=(SELECT max(id) FROM runs WHERE conversation_id=?1) AND status='paused'",
            [chat], |r| Ok(json!({"id":r.get::<_,i64>(0)?, "message":r.get::<_,String>(1)?, "images":r.get::<_,Option<Value>>(2)?, "unknown":r.get::<_,bool>(3)?,"loop_pause":r.get::<_,Option<bool>>(4)?}))
        ).optional()
    }

    pub fn runs(&self, conversation: i64, desktop: bool) -> Result<Vec<Value>> {
        self.run_records(conversation, desktop, None)
    }

    /// 打开追踪视图时只刷新选中的任务，始终按原会话和访问级别过滤。
    pub fn run_records(
        &self,
        conversation: i64,
        desktop: bool,
        run: Option<i64>,
    ) -> Result<Vec<Value>> {
        self.run_page(conversation, desktop, run, None, None, None)
    }

    /// 详情页只传最近一段或有变动的尾部，整轮统计不受分页影响。
    pub fn run_page(
        &self,
        conversation: i64,
        desktop: bool,
        run: Option<i64>,
        limit: Option<u32>,
        before: Option<i64>,
        since: Option<i64>,
    ) -> Result<Vec<Value>> {
        let page_size = limit.map_or(-1, |n| n.clamp(1, 200) as i64);
        let db = self.db();
        let mut steps = db.prepare(
            "SELECT agent_id,kind,name,status,call_id,detail,result,cast(started_ms-created_ms AS INTEGER),cast(finished_ms-coalesce(started_ms,created_ms) AS INTEGER),(SELECT meter FROM model_usage WHERE step_id=run_steps.id),
             (SELECT json_extract(owner.detail,'$.agent') FROM run_steps owner
                WHERE owner.id=coalesce(run_steps.worker_step,run_steps.id) AND owner.name='workflow_stage'
                AND owner.agent_id=run_steps.agent_id),
             cast(created_ms-(SELECT min(created_ms) FROM run_steps WHERE run_id=?1) AS INTEGER),
             cast(coalesce(finished_ms,CASE WHEN status IN ('started','awaiting_approval')
                 THEN unixepoch('subsec')*1000 END)-created_ms AS INTEGER)
             ,id FROM run_steps WHERE run_id=?1 AND id<?2 AND id>=?3 ORDER BY id DESC LIMIT ?4",
        )?;
        let mut totals=db.prepare(
            "SELECT count(*),count(m.step_id),coalesce(sum(json_extract(m.meter,'$.tokens')),0),
             coalesce(sum(json_extract(m.meter,'$.cached')),0),coalesce(max(json_extract(m.meter,'$.estimated')),0),
             coalesce(max(s.status='unknown'),0),coalesce(max(s.name IN ('workflow_stage','plan_tasks','merge_group','skill_workflow')),0),
             coalesce(max(s.name='replan'),0),coalesce(max(s.name='loop_pause'),0),
             coalesce(sum(json_extract(m.meter,'$.input')),0),coalesce(sum(json_extract(m.meter,'$.output')),0)
             FROM run_steps s LEFT JOIN model_usage m ON m.step_id=s.id WHERE s.run_id=?",

        )?;
        let mut runs = db.prepare(
            "SELECT id,agent_id,workspace_id,input,status,error
             ,EXISTS(SELECT 1 FROM workflow_proposals p JOIN run_steps s ON p.step_id=s.id WHERE s.run_id=runs.id)
             ,EXISTS(SELECT 1 FROM file_changes WHERE run_id=runs.id)
             ,pause_requested,detached
             FROM runs WHERE conversation_id=?1 AND (?2 IS NULL OR id=?2) ORDER BY id",
        )?;
        runs.query_map(params![conversation,run], |row| {
            let id: i64 = row.get(0)?;
            let summary=if limit.is_some() && desktop {
                totals.query_row([id],|r| Ok(json!({"count":r.get::<_,i64>(0)?,"calls":r.get::<_,i64>(1)?,
                    "tokens":r.get::<_,i64>(2)?,"cached":r.get::<_,i64>(3)?,"estimated":r.get::<_,bool>(4)?,
                    "unknown":r.get::<_,bool>(5)?,"collaborative":r.get::<_,bool>(6)?,"replan":r.get::<_,bool>(7)?,
                    "loop_pause":r.get::<_,bool>(8)?,"input":r.get::<_,i64>(9)?,"output":r.get::<_,i64>(10)?})))?
            }else{Value::Null};
            let mut entries = steps.query_map([id,before.unwrap_or(i64::MAX),since.unwrap_or(0),page_size], |step| {
                let mut record = json!({
                    "agent_id": step.get::<_,i64>(0)?, "kind": step.get::<_,String>(1)?,
                    "name": step.get::<_,String>(2)?, "status": step.get::<_,String>(3)?,
                    "call_id": step.get::<_,Option<String>>(4)?,
                });
                record["usage"]=step.get::<_,Option<Value>>(9)?.unwrap_or(Value::Null);
                if desktop {
                    if limit.is_some() {record["step_id"]=json!(step.get::<_,i64>(13)?);}
                    if let Some(name) = step.get::<_, Option<String>>(10)? {
                        record["worker_name"] = name.into();
                    }
                    record["detail"] = step.get::<_,Option<String>>(5)?.into();
                    record["offset_ms"]=step.get::<_,Option<i64>>(11)?.into();
                    record["span_ms"]=step.get::<_,Option<i64>>(12)?.into();
                    record["wait_ms"]=step.get::<_,Option<i64>>(7)?.into();
                    record["duration_ms"]=step.get::<_,Option<i64>>(8)?.into();
                    record["result"] = step.get::<_,Option<String>>(6)?.into();
                }
                Ok(record)
            })?.collect::<Result<Vec<_>>>()?;
            entries.reverse();
            Ok(json!({
                "stats":summary,
                "id": id, "agent_id": row.get::<_,i64>(1)?, "workspace_id": row.get::<_,Option<i64>>(2)?,
                "message": row.get::<_,String>(3)?, "status": row.get::<_,String>(4)?,
                "detached": row.get::<_,bool>(9)?,
                "pausing": desktop && row.get::<_,bool>(8)? && row.get::<_,String>(4)? == "running",
                "error": row.get::<_,Option<String>>(5)?, "steps": entries, "has_proposals":desktop && row.get::<_,bool>(6)?, "has_changes":desktop && row.get::<_,bool>(7)?
            }))
        })?.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_runs_receive_pause_requested_column() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id INTEGER NOT NULL,
                agent_id INTEGER NOT NULL, workspace_id INTEGER, input TEXT NOT NULL,
                status TEXT NOT NULL, error TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
             INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(1,1,1,'test','paused');",
        )?;
        init(&db)?;
        init(&db)?;
        let pause: i64 =
            db.query_row("SELECT pause_requested FROM runs WHERE id=1", [], |row| {
                row.get(0)
            })?;
        assert_eq!(pause, 0);
        Ok(())
    }
}
