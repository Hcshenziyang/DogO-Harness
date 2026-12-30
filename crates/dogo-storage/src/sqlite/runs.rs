use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

/// 模型始终读取原始 body。预览只用于桌面端的小图。
pub struct ImageAttachment {
    pub digest: String,
    pub body: Vec<u8>,
    pub preview: Option<Vec<u8>>,
}

/// 回合和步骤有独立游标，步骤增量仍按原 step_id 计算。
#[derive(Default, serde::Deserialize)]
pub struct RunQuery {
    pub run_id: Option<i64>,
    pub run_limit: Option<u32>,
    pub before_run: Option<i64>,
    pub limit: Option<u32>,
    pub before: Option<i64>,
    pub since: Option<i64>,
}

#[derive(serde::Serialize)]
pub struct RunPage {
    pub runs: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earlier_run: Option<i64>,
}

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
    Tool,
    Approval,
    Model,
    Control,
}
impl StepKind {
    fn label(self) -> &'static str {
        match self {
            Self::Tool | Self::Approval => "tool",
            Self::Model => "model",
            Self::Control => "control",
        }
    }
}

/// 崩溃恢复与主动停止共用规则。未知的外部操作可能已有副作用，不能自动重放。
fn interrupt_steps(db: &Connection, run: Option<i64>, read_only: &[&str]) -> Result<()> {
    // 隔离副本只保留暂存结果。真正改动工作区的合并若没写完回执，恢复时必须先核对。
    db.execute(
        "UPDATE run_steps SET status=CASE
            WHEN status='awaiting_approval' THEN 'not_executed'
            WHEN kind='control' AND name='supervisor_merge' THEN 'unknown'
            WHEN kind='tool' AND worker_step IS NOT NULL AND argument_digest IS NULL
                 AND name IN ('write_file','edit_file','edit_range')
                 AND CASE WHEN json_valid(detail) THEN json_type(detail,'$.staged')='true' ELSE 0 END
                 THEN 'interrupted'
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

    /// 无所属步骤的辅助推理只累加月度数字。任一笔缺少报价，整月费用继续保留为 NULL。
    pub fn add_auxiliary_usage(&self, provider: &str, model: &str, meter: &Value) -> Result<()> {
        self.db().execute(
            "INSERT INTO auxiliary_usage(provider,model,requests,tokens,estimated,usd)
             VALUES(?1,?2,1,json_extract(?3,'$.tokens'),json_extract(?3,'$.estimated'),json_extract(?3,'$.usd'))
             ON CONFLICT(month,provider,model) DO UPDATE SET
                requests=requests+1, tokens=tokens+excluded.tokens,
                estimated=estimated+excluded.estimated, usd=usd+excluded.usd",
            params![provider, model, meter],
        )?;
        Ok(())
    }

    /// 调度只接收本轮的汇总数字。费用没有报价时不把部分费用当作总额。
    pub fn run_meter(&self, run: i64) -> Result<Value> {
        self.db().query_row(
            "SELECT count(u.step_id),coalesce(sum(json_extract(u.meter,'$.tokens')),0),
                    coalesce(sum(json_extract(u.meter,'$.estimated')),0),
                    CASE WHEN count(u.step_id)=count(json_extract(u.meter,'$.usd'))
                         THEN sum(json_extract(u.meter,'$.usd')) END,
                    max(0,unixepoch()-unixepoch(r.created_at))
             FROM runs r LEFT JOIN run_steps s ON s.run_id=r.id
             LEFT JOIN model_usage u ON u.step_id=s.id WHERE r.id=?1 GROUP BY r.id",
            [run], |r| Ok(json!({"requests":r.get::<_,i64>(0)?, "tokens":r.get::<_,i64>(1)?,
                "estimated":r.get::<_,i64>(2)?, "usd":r.get::<_,Option<f64>>(3)?, "seconds":r.get::<_,i64>(4)?})))
    }

    /// 只给接手者提供操作状态。包含临时执行和中断恢复的记录，禁止按结果正文猜测是否成功。
    pub fn run_actions(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT name,status,count(*),max(id),
                    CASE WHEN kind='tool' AND worker_step IS NOT NULL AND argument_digest IS NULL
                         AND name IN ('write_file','edit_file','edit_range') AND json_valid(detail)
                         THEN coalesce(json_type(detail,'$.staged')='true',0) ELSE 0 END AS staged
             FROM run_steps WHERE run_id=?1 AND (kind='tool' OR (kind='control' AND name='supervisor_merge'))
                 AND status!='not_executed'
             GROUP BY name,status,staged ORDER BY max(id)")?;
        stmt.query_map([run],|r| Ok(json!({"tool":r.get::<_,String>(0)?, "status":r.get::<_,String>(1)?,
            "count":r.get::<_,i64>(2)?, "last_step":r.get::<_,i64>(3)?,"staged":r.get::<_,bool>(4)?})))?.collect()
    }

    pub fn usage(&self) -> Result<Value> {
        let db = self.db();
        let mut stmt = db.prepare(
            "WITH usage(month,provider,model,requests,tokens,estimated,usd) AS (
                SELECT month,provider,model,1,json_extract(meter,'$.tokens'),
                       json_extract(meter,'$.estimated'),json_extract(meter,'$.usd') FROM model_usage
                UNION ALL
                SELECT month,provider,model,requests,tokens,estimated,usd FROM auxiliary_usage
             )
             SELECT provider,model,sum(requests),sum(tokens),sum(estimated),
                    CASE WHEN count(*)=count(usd) THEN sum(usd) END
             FROM usage WHERE month=strftime('%Y-%m','now')
             GROUP BY provider,model ORDER BY 4 DESC",
        )?;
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
        self.create_run_with_images(conversation, agent, workspace, input, request, &[], None)
    }

    pub fn image(&self, conversation: i64, digest: &str) -> Result<Vec<u8>> {
        self.db().query_row(
            "SELECT body FROM conversation_images WHERE conversation_id=? AND digest=?",
            params![conversation, digest],
            |r| r.get(0),
        )
    }

    /// 先按会话和摘要定位，再分段读 BLOB。每片释放连接，避免排在大图后的控制请求等整张图。
    pub fn image_chunk(
        &self,
        conversation: i64,
        digest: &str,
        preview: bool,
        offset: usize,
    ) -> Result<(Vec<u8>, usize)> {
        const CHUNK: usize = 768 * 1024;
        let db = self.db();
        let (row, has_preview) = db.query_row(
            "SELECT rowid,preview IS NOT NULL FROM conversation_images WHERE conversation_id=? AND digest=?",
            params![conversation,digest], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?)))?;
        let column = if preview && has_preview {
            "preview"
        } else {
            "body"
        };
        let blob = db.blob_open(rusqlite::MAIN_DB, "conversation_images", column, row, true)?;
        let total = blob.len();
        if offset >= total {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let mut data = vec![0; (total - offset).min(CHUNK)];
        blob.read_at_exact(&mut data, offset)?;
        Ok((data, total))
    }

    /// 图片和受理记录同事务写入。请求、历史、断点只保存会话内的摘要引用。
    #[allow(clippy::too_many_arguments)]
    pub fn create_run_with_images(
        &self,
        conversation: i64,
        agent: i64,
        workspace: Option<i64>,
        input: &str,
        request: &Value,
        images: &[ImageAttachment],
        mode: Option<&str>,
    ) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for image in images {
            tx.execute(
                "INSERT INTO conversation_images(conversation_id,digest,body,preview) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
                params![conversation, image.digest, image.body, image.preview],
            )?;
        }
        let run = Self::insert_run(&tx, conversation, agent, workspace, input, request, mode)?;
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
        mode: Option<&str>,
    ) -> Result<i64> {
        let run: i64 = tx.query_row(
            "INSERT INTO runs(conversation_id,agent_id,workspace_id,input,status)
            SELECT c.id,a.id,?3,?4,'queued' FROM agents a JOIN conversations c ON c.default_agent_id=a.id
              WHERE c.id=?1 AND a.id=?2 AND a.deleted=0 RETURNING id",
            params![conversation, agent, workspace, input],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO run_requests(run_id,conversation_id,request_id,payload,resume_mode) VALUES(?,?,?,?,?)",
            params![run, conversation, request["request_id"].as_str(), request, mode],
        )?;
        super::tasks::attach(tx, conversation, run, request)?;
        Ok(run)
    }
    pub fn interrupt_abandoned_runs(&self, read_only: &[&str]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        interrupt_steps(&tx, None, read_only)?;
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

    /// Only active runs, without full histories, model input or command output.
    pub fn activity(&self) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare(
            "SELECT r.id,r.conversation_id,r.status,coalesce(c.title,substr(r.input,1,60)),
              c.default_agent_id,c.project_id,coalesce(s.agent_id,r.agent_id),s.kind,s.name,
              EXISTS(SELECT 1 FROM run_steps p WHERE p.run_id=r.id AND p.status='awaiting_approval')
             FROM runs r JOIN conversations c ON c.id=r.conversation_id
             LEFT JOIN run_steps s ON s.id=(SELECT max(last.id) FROM run_steps last WHERE last.run_id=r.id)
             WHERE r.status IN ('running','stopping','queued') ORDER BY r.id")?;
        query.query_map([],|row|Ok(json!({
            "id":row.get::<_,i64>(0)?, "status":row.get::<_,String>(2)?,
            "chat":{"id":row.get::<_,i64>(1)?,"title":row.get::<_,String>(3)?,
                    "default_agent_id":row.get::<_,i64>(4)?,"project_id":row.get::<_,Option<i64>>(5)?},
            "agent_id":row.get::<_,i64>(6)?, "kind":row.get::<_,Option<String>>(7)?,
            "name":row.get::<_,Option<String>>(8)?, "pending":row.get::<_,bool>(9)?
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
        self.run_page(
            conversation,
            desktop,
            RunQuery {
                run_id: run,
                ..Default::default()
            },
        )
        .map(|page| page.runs)
    }

    /// 大结果按步骤展开后读取。字节游标避免长文本反复从头解码，末尾保留完整 UTF-8 字符。
    pub fn step_result(&self, chat: i64, run: i64, step: i64, offset: usize) -> Result<Value> {
        const CHUNK: usize = 64 * 1024;
        let db = self.db();
        let row_id = db.query_row(
            "SELECT s.rowid FROM run_steps s JOIN runs r ON r.id=s.run_id
            WHERE r.conversation_id=? AND r.id=? AND s.id=? AND s.result IS NOT NULL",
            params![chat, run, step],
            |r| r.get::<_, i64>(0),
        )?;
        let blob = db.blob_open(rusqlite::MAIN_DB, "run_steps", "result", row_id, true)?;
        let total = blob.len();
        if offset >= total {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let mut data = vec![0; (total - offset).min(CHUNK)];
        blob.read_at_exact(&mut data, offset)?;
        drop(blob);
        drop(db);
        if let Err(error) = std::str::from_utf8(&data) {
            if error.error_len().is_some()
                || error.valid_up_to() == 0
                || offset + data.len() == total
            {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                ));
            }
            data.truncate(error.valid_up_to());
        }
        let end = offset + data.len();
        let text = String::from_utf8(data).expect("已检查 UTF-8");
        Ok(json!({"text":text, "total":total,"next":(end<total).then_some(end)}))
    }

    /// 详情页只传最近一段或有变动的尾部，整轮统计不受分页影响。
    pub fn run_page(&self, conversation: i64, desktop: bool, query: RunQuery) -> Result<RunPage> {
        let RunQuery {
            run_id: run,
            run_limit,
            before_run,
            limit,
            before,
            since,
        } = query;
        let last_run = run.unwrap_or_else(|| before_run.unwrap_or(i64::MAX).saturating_sub(1));
        let max_runs = run_limit.map_or(-1, |n| i64::from(n.clamp(1, 100)));
        let page_size = limit.map_or(-1, |n| n.clamp(1, 200) as i64);
        let db = self.db();
        let mut steps = db.prepare_cached(
            "SELECT agent_id,kind,name,status,call_id,detail,
             CASE WHEN ?4<0 OR octet_length(result)<=4096 THEN result END,cast(started_ms-created_ms AS INTEGER),cast(finished_ms-coalesce(started_ms,created_ms) AS INTEGER),(SELECT meter FROM model_usage WHERE step_id=run_steps.id),
             cast(created_ms-coalesce(?5, (SELECT min(created_ms) FROM run_steps WHERE run_id=?1)) AS INTEGER),
             cast(coalesce(finished_ms,CASE WHEN status IN ('started','awaiting_approval')
                 THEN unixepoch('subsec')*1000 END)-created_ms AS INTEGER)
             ,id,octet_length(result) FROM run_steps WHERE run_id=?1 AND id<?2 AND id>=?3 ORDER BY id DESC LIMIT ?4",
        )?;
        // 时间偏移与统计共用整轮起点，翻页不再为起点单独扫描所有步骤。
        // 只有实际计量的步骤才解析用量 JSON。
        let mut totals=db.prepare_cached(
            "SELECT count(*),count(m.step_id),coalesce(sum(json_extract(m.meter,'$.tokens')) FILTER(WHERE m.step_id IS NOT NULL),0),
             coalesce(sum(json_extract(m.meter,'$.cached')) FILTER(WHERE m.step_id IS NOT NULL),0),coalesce(max(json_extract(m.meter,'$.estimated')) FILTER(WHERE m.step_id IS NOT NULL),0),
             coalesce(max(s.status='unknown'),0),
             coalesce(max(s.name='loop_pause'),0),
             coalesce(sum(json_extract(m.meter,'$.input')) FILTER(WHERE m.step_id IS NOT NULL),0),coalesce(sum(json_extract(m.meter,'$.output')) FILTER(WHERE m.step_id IS NOT NULL),0),min(s.created_ms),
             count(m.step_id) FILTER(WHERE s.kind='control' AND s.name IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment'))
             FROM run_steps s LEFT JOIN model_usage m ON m.step_id=s.id WHERE s.run_id=?",

        )?;
        let mut runs = db.prepare_cached(
            "SELECT id,agent_id,workspace_id,input,status,error
             ,EXISTS(SELECT 1 FROM file_changes WHERE run_id=runs.id)
             ,pause_requested,detached
             FROM runs WHERE conversation_id=?1 AND id>=?2 AND id<=?3 ORDER BY id DESC LIMIT ?4",
        )?;
        let mut records = runs.query_map(params![conversation, run.unwrap_or(0), last_run, max_runs], |row| {
            let id: i64 = row.get(0)?;
            let (summary,origin)=if limit.is_some() && desktop {
                totals.query_row([id],|r| Ok((json!({"count":r.get::<_,i64>(0)?,"calls":r.get::<_,i64>(1)?,
                    "background_calls":r.get::<_,i64>(10)?,
                    "tokens":r.get::<_,i64>(2)?,"cached":r.get::<_,i64>(3)?,"estimated":r.get::<_,bool>(4)?,
                    "unknown":r.get::<_,bool>(5)?,
                    "loop_pause":r.get::<_,bool>(6)?,"input":r.get::<_,i64>(7)?,"output":r.get::<_,i64>(8)?}),r.get::<_,Option<f64>>(9)?)))?
            }else{(Value::Null,None)};
            let mut entries = steps.query_map(params![id,before.unwrap_or(i64::MAX),since.unwrap_or(0),page_size,origin], |step| {
                let mut record = json!({
                    "agent_id": step.get::<_,i64>(0)?, "kind": step.get::<_,String>(1)?,
                    "name": step.get::<_,String>(2)?, "status": step.get::<_,String>(3)?,
                    "call_id": step.get::<_,Option<String>>(4)?,
                });
                record["usage"]=step.get::<_,Option<Value>>(9)?.unwrap_or(Value::Null);
                if desktop {
                    if limit.is_some() {record["step_id"]=json!(step.get::<_,i64>(12)?);}
                    record["detail"] = step.get::<_,Option<String>>(5)?.into();
                    record["offset_ms"]=step.get::<_,Option<i64>>(10)?.into();
                    record["span_ms"]=step.get::<_,Option<i64>>(11)?.into();
                    record["wait_ms"]=step.get::<_,Option<i64>>(7)?.into();
                    record["duration_ms"]=step.get::<_,Option<i64>>(8)?.into();
                    record["result"] = step.get::<_,Option<String>>(6)?.into();
                    if record["result"].is_null() && let Some(size) = step.get::<_,Option<i64>>(13)? {
                        record["result_bytes"] = size.into();
                    }
                }
                Ok(record)
            })?.collect::<Result<Vec<_>>>()?;
            entries.reverse();
            Ok(json!({
                "stats":summary,
                "task":if desktop {super::tasks::snapshot(&db,conversation,id,None)?}else{None},
                "id": id, "agent_id": row.get::<_,i64>(1)?, "workspace_id": row.get::<_,Option<i64>>(2)?,
                "message": row.get::<_,String>(3)?, "status": row.get::<_,String>(4)?,
                "detached": row.get::<_,bool>(8)?,
                "pausing": desktop && row.get::<_,bool>(7)? && row.get::<_,String>(4)? == "running",
                "error": row.get::<_,Option<String>>(5)?, "steps": entries, "has_changes":desktop && row.get::<_,bool>(6)?
            }))
        })?.collect::<Result<Vec<_>>>()?;
        records.reverse();
        let mut earlier_run = None;
        if run.is_none()
            && records.len() as i64 == max_runs
            && let Some(id) = records[0]["id"].as_i64()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM runs WHERE conversation_id=? AND id<?)",
                params![conversation, id],
                |r| r.get::<_, bool>(0),
            )?
        {
            earlier_run = Some(id);
        }
        Ok(RunPage {
            runs: records,
            earlier_run,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paged_trace_preserves_run_wide_clock_and_only_counts_metered_steps() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
        let mut ids = vec![];
        for (kind, name, time) in [
            ("model", "lead", Some(510)),
            ("tool", "file", Some(400)),
            ("control", "supervisor_reflection", None),
            ("tool", "loop_pause", Some(720)),
        ] {
            ids.push(store.db().query_row(
                "INSERT INTO run_steps(run_id,agent_id,kind,name,status,created_ms)
                 VALUES(?1,1,?2,?3,'succeeded',?4) RETURNING id",
                params![run, kind, name, time],
                |r| r.get::<_, i64>(0),
            )?);
        }
        store.add_usage(
            ids[0],
            "local",
            "lead",
            &json!({"input":7,"output":4,"tokens":11,"cached":2}),
        )?;
        store.add_usage(
            ids[2],
            "local",
            "check",
            &json!({"input":2,"output":1,"tokens":3,"estimated":true}),
        )?;
        let all = store.run_records(chat, true, Some(run))?;
        let steps = &all[0]["steps"];
        for (index, offset) in [json!(110), json!(0), Value::Null, json!(320)]
            .into_iter()
            .enumerate()
        {
            let page = store.run_page(
                chat,
                true,
                RunQuery {
                    run_id: Some(run),
                    limit: Some(1),
                    before: ids.get(index + 1).copied(),
                    ..Default::default()
                },
            )?;
            let item = &page.runs[0];
            assert_eq!(
                item["stats"],
                json!({"count":4,"calls":2,"background_calls":1,"tokens":14,"input":9,"output":5,"cached":2,"estimated":true,"unknown":false,"loop_pause":true})
            );
            assert_eq!(item["steps"][0]["step_id"], ids[index]);
            assert_eq!(item["steps"][0]["offset_ms"], offset);
            assert_eq!(steps[index]["offset_ms"], offset);
        }
        Ok(())
    }

    #[test]
    fn partial_prices_never_look_like_the_total_cost() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
        for (kind, price) in [(StepKind::Model, Some(0.25)), (StepKind::Control, None)] {
            let step = store.record_step(StepStart {
                run,
                agent: 1,
                kind,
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
                &json!({"tokens":10,"estimated":price.is_none(),"usd":price}),
            )?;
            store.update_step(step, "completed", None)?;
            let month = &store.usage()?["usage"][0];
            assert_eq!(month["usd"], json!(price));
            let meter = store.run_meter(run)?;
            for key in ["requests", "tokens", "estimated", "usd"] {
                assert_eq!(month[key], meter[key], "{key}");
            }
        }
        Ok(())
    }

    #[test]
    fn auxiliary_usage_is_monthly_and_never_changes_the_run_meter() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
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
        let exact = json!({"tokens":12,"estimated":false,"usd":0.25});
        store.add_usage(step, "gateway", "test", &exact)?;
        store.add_auxiliary_usage("gateway", "test", &exact)?;
        store.add_auxiliary_usage("gateway", "test", &exact)?;
        assert_eq!(
            store.usage()?["usage"],
            json!([{
                "provider":"gateway","model":"test","requests":3,"tokens":36,"estimated":0,"usd":0.75
            }])
        );
        store.add_auxiliary_usage("gateway", "test", &json!({"tokens":5,"estimated":true}))?;
        store.add_auxiliary_usage("gateway", "test", &exact)?;
        store.add_auxiliary_usage("other", "test", &exact)?;
        store.add_auxiliary_usage("gateway", "old", &exact)?;
        store.db().execute(
            "UPDATE auxiliary_usage SET month='2000-01' WHERE model='old'",
            [],
        )?;
        assert_eq!(
            store.usage()?["usage"],
            json!([
                {"provider":"gateway","model":"test","requests":5,"tokens":53,"estimated":1,"usd":null},
                {"provider":"other","model":"test","requests":1,"tokens":12,"estimated":0,"usd":0.25}
            ])
        );
        let meter = store.run_meter(run)?;
        assert_eq!(meter["requests"], 1);
        for key in ["tokens", "usd"] {
            assert_eq!(meter[key], exact[key]);
        }
        Ok(())
    }

    #[test]
    fn large_results_are_fetched_only_for_the_owning_run_without_splitting_utf8() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run(chat, 1, None, "test", &json!({}))?;
        let text = "前文".repeat(11000) + "\0结尾";
        let id = store.db().query_row(
            "INSERT INTO run_steps(run_id,agent_id,kind,name,status,result) VALUES(?,1,'tool','test','completed',?) RETURNING id",
            params![run,text],|r|r.get::<_,i64>(0))?;
        let page = store.run_page(
            chat,
            true,
            RunQuery {
                limit: Some(1),
                ..Default::default()
            },
        )?;
        let step = &page.runs[0]["steps"][0];
        assert!(step["result"].is_null());
        assert_eq!(step["result_bytes"], text.len());
        assert!(store.step_result(chat + 1, run, id, 0).is_err());
        assert!(store.step_result(chat, run + 1, id, 0).is_err());
        assert!(store.step_result(chat, run, id, 1).is_err());
        let first = store.step_result(chat, run, id, 0)?;
        let second = store.step_result(chat, run, id, first["next"].as_u64().unwrap() as usize)?;
        assert!(second["next"].is_null());
        assert_eq!(
            first["text"].as_str().unwrap().to_owned() + second["text"].as_str().unwrap(),
            text
        );
        assert_eq!(
            store.run_records(chat, true, Some(run))?[0]["steps"][0]["result"],
            text
        );
        Ok(())
    }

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
