//! 终态触发器覆盖取消、重启中断以及同一运行的手动恢复。
use super::SqliteStore;
use ring::digest::{SHA256, digest};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS automation_settings(source TEXT PRIMARY KEY,enabled INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS trigger_plans(id INTEGER PRIMARY KEY AUTOINCREMENT,source TEXT NOT NULL,config TEXT NOT NULL,due INTEGER,error TEXT);
 CREATE TABLE IF NOT EXISTS session_deliveries(
 id INTEGER PRIMARY KEY AUTOINCREMENT,source TEXT NOT NULL,stable_key TEXT NOT NULL,request_hash BLOB NOT NULL,
 chat INTEGER NOT NULL,project INTEGER,agent INTEGER NOT NULL,body TEXT,run INTEGER UNIQUE,delegation TEXT,
 state TEXT NOT NULL,consumer INTEGER,replace_key TEXT,expires INTEGER,created INTEGER NOT NULL DEFAULT(unixepoch()),
 UNIQUE(source,stable_key));
 CREATE INDEX IF NOT EXISTS delivery_inbox ON session_deliveries(chat,state,agent,id);
 CREATE INDEX IF NOT EXISTS delivery_rate ON session_deliveries(source,created);
 CREATE INDEX IF NOT EXISTS delivery_consumer ON session_deliveries(consumer);
 CREATE TABLE IF NOT EXISTS notification_batches(run INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE);
 CREATE TABLE IF NOT EXISTS run_returns(
 run INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,attempt INTEGER NOT NULL,target TEXT NOT NULL,
 outcome TEXT,summary TEXT,receipt INTEGER,error TEXT,tries INTEGER NOT NULL DEFAULT 0,due INTEGER NOT NULL DEFAULT 0,
 PRIMARY KEY(run,attempt));
 CREATE INDEX IF NOT EXISTS outstanding_returns ON run_returns(due) WHERE receipt IS NULL AND outcome IS NOT NULL;
 CREATE TRIGGER IF NOT EXISTS delivery_deleted AFTER DELETE ON conversations BEGIN
 UPDATE session_deliveries SET body=NULL,delegation=NULL,replace_key=NULL,state='deleted' WHERE chat=OLD.id;
 END;
 CREATE TRIGGER IF NOT EXISTS delivery_moved AFTER UPDATE OF project_id ON conversations WHEN OLD.project_id IS NOT NEW.project_id BEGIN
 UPDATE session_deliveries SET state='stale' WHERE chat=OLD.id AND state IN ('pending','bound');
 END;
 CREATE TRIGGER IF NOT EXISTS delivery_terminal AFTER UPDATE OF status ON runs
 WHEN NEW.status IN ('interrupted','failed','cancelled','succeeded') BEGIN
 UPDATE run_returns SET outcome=NEW.status WHERE run=NEW.id AND outcome IS NULL;
 UPDATE session_deliveries SET state=CASE NEW.status WHEN 'succeeded' THEN 'consumed' WHEN 'cancelled' THEN 'pending' ELSE 'bound' END,
 consumer=CASE WHEN NEW.status='cancelled' THEN NULL ELSE consumer END WHERE consumer=NEW.id AND state='bound';
 END;
 CREATE TRIGGER IF NOT EXISTS delivery_resume AFTER UPDATE OF status ON runs WHEN NEW.status='queued' AND OLD.status IN ('failed','cancelled','interrupted') BEGIN
 INSERT INTO run_returns(run,attempt,target) SELECT run,attempt+1,target FROM run_returns WHERE run=NEW.id ORDER BY attempt DESC LIMIT 1;
 END;")
}

#[derive(Debug, serde::Serialize, Clone)]
pub struct DeliveryReceipt {
    pub delivery_id: i64,
    pub conversation_id: i64,
    pub run_id: Option<i64>,
    pub duplicate: bool,
}
pub struct DeliveryWrite<'a> {
    pub task: Option<super::TaskBinding<'a>>,
    pub source: &'a str,
    pub key: &'a str,
    pub request: &'a Value,
    pub chat: Option<i64>,
    pub project: Option<i64>,
    pub agent: i64,
    pub title: Option<&'a str>,
    pub text: &'a str,
    pub run: Option<(&'a Value, Option<i64>)>,
    pub on_finish: Option<Value>,
    pub delegation: Option<Value>,
    pub readable: bool,
    pub replace_key: Option<&'a str>,
    pub expires: Option<i64>,
}
/// 来源标识、所属项目及可选的委派授权记录。
pub type DeliveryOrigin = (String, Option<i64>, Option<Value>);

pub struct PendingReturn {
    pub run: i64,
    pub attempt: i64,
    pub source: String,
    pub project: Option<i64>,
    pub target: Value,
    pub outcome: String,
    pub summary: String,
    pub detached: bool,
    pub chat: i64,
    pub agent: i64,
    pub workspace: Option<i64>,
}
fn hash(request: &Value) -> Vec<u8> {
    digest(&SHA256, request.to_string().as_bytes())
        .as_ref()
        .to_vec()
}
impl SqliteStore {
    pub fn prior_delivery(
        &self,
        source: &str,
        key: &str,
        request: &Value,
    ) -> Result<Option<(DeliveryReceipt, bool)>> {
        self.db().query_row("SELECT id,chat,run,request_hash=?3 AND body IS NOT NULL FROM session_deliveries WHERE source=?1 AND stable_key=?2",params![source,key,hash(request)],|r| Ok((DeliveryReceipt{delivery_id:r.get(0)?,conversation_id:r.get(1)?,run_id:r.get(2)?,duplicate:true},r.get(3)?))).optional()
    }
    pub fn delivery_enabled(&self, source: &str) -> Result<bool> {
        self.db().query_row("SELECT NOT EXISTS(SELECT 1 FROM automation_settings WHERE source IN ('*',?) AND NOT enabled)",[source],|r|r.get(0))
    }
    pub fn switch_delivery(&self, source: &str, enabled: bool) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO automation_settings VALUES(?,?)",
            params![source, enabled],
        )?;
        Ok(())
    }
    pub fn delivery_origin(&self, run: i64) -> Result<Option<DeliveryOrigin>> {
        self.db()
            .query_row(
                "SELECT source,project,delegation FROM session_deliveries WHERE run=?",
                [run],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
    }
    // None 表示超出限额，未提交任何写入。调用者持有受理锁；数据库唯一约束提供最后一道检查。
    pub fn commit_delivery(&self, d: DeliveryWrite<'_>) -> Result<Option<DeliveryReceipt>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if !tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM automation_settings WHERE source IN ('*',?) AND NOT enabled)",[d.source],|r|r.get::<_,bool>(0))?{return Err(rusqlite::Error::QueryReturnedNoRows)}
        if tx.query_row(
            "SELECT count(*)>=60 FROM session_deliveries WHERE source=? AND created>unixepoch()-60",
            [d.source],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        let chat = if let Some(task) = &d.task {
            super::tasks::task_chat(&tx, &d, task)?
        } else {
            match d.chat {Some(id)=>tx.query_row("SELECT c.id FROM conversations c JOIN agents a ON a.id=?2 AND a.deleted=0 WHERE c.id=?1 AND c.project_id IS ?3 AND NOT c.archived AND c.parent_conversation_id IS NULL",params![id,d.agent,d.project],|r|r.get(0))?,None=>Self::insert_chat(&tx,d.agent,d.project,d.title)?.id}
        };
        let run = if let Some((request, workspace)) = d.run {
            Some(Self::insert_run(
                &tx,
                chat,
                d.agent,
                workspace,
                request["message"]
                    .as_str()
                    .ok_or(rusqlite::Error::InvalidQuery)?,
                request,
            )?)
        } else {
            None
        };
        if let Some(binding) = d.task {
            tx.execute(
                "INSERT INTO task_runs(run,source,plan,slot,spec) VALUES(?,?,?,?,?)",
                params![run, d.source, binding.plan, binding.slot, binding.spec],
            )?;
        }
        if let Some(key) = d.replace_key {
            tx.execute("UPDATE session_deliveries SET state='replaced' WHERE source=? AND chat=? AND agent=? AND replace_key=? AND state IN ('visible','pending')",params![d.source,chat,d.agent,key])?;
        }
        let state = if run.is_some() {
            "run"
        } else if d.readable {
            "pending"
        } else {
            "visible"
        };
        if run.is_none() {
            tx.execute("UPDATE session_deliveries SET state='expired' WHERE chat=? AND state IN ('visible','pending') AND expires<=unixepoch()",[chat])?;
            if tx.query_row("SELECT count(*)>=128 FROM session_deliveries WHERE chat=? AND state IN ('pending','bound')",[chat],|r|r.get::<_,bool>(0))? && d.readable{return Ok(None)}
        }
        tx.execute("INSERT INTO session_deliveries(source,stable_key,request_hash,chat,project,agent,body,run,delegation,state,replace_key,expires) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",params![d.source,d.key,hash(d.request),chat,d.project,d.agent,d.text,run,d.delegation,state,d.replace_key,d.expires])?;
        let delivery_id = tx.last_insert_rowid();
        if let (Some(run), Some(target)) = (run, d.on_finish) {
            tx.execute(
                "INSERT INTO run_returns(run,attempt,target) VALUES(?,1,?)",
                params![run, target],
            )?;
        }
        tx.execute(
            "UPDATE conversations SET updated_at=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?",
            [chat],
        )?;
        tx.commit()?;
        Ok(Some(DeliveryReceipt {
            delivery_id,
            conversation_id: chat,
            run_id: run,
            duplicate: false,
        }))
    }
    pub fn bind_notifications(&self, chat: i64, agent: i64, run: i64) -> Result<Vec<Value>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if tx.execute(
            "INSERT OR IGNORE INTO notification_batches VALUES(?)",
            [run],
        )? == 1
        {
            tx.execute("UPDATE session_deliveries SET consumer=?1,state='bound' WHERE id IN (SELECT id FROM session_deliveries WHERE chat=?2 AND agent=?3 AND state='pending' AND (expires IS NULL OR expires>unixepoch()) ORDER BY id LIMIT 4)",params![run,chat,agent])?;
        }
        let rows=tx.prepare("SELECT source,body FROM session_deliveries WHERE consumer=? AND state='bound' ORDER BY id")?.query_map([run],|r|Ok(json!({"source":r.get::<_,String>(0)?,"text":r.get::<_,String>(1)?})))?.collect::<Result<_>>()?;
        tx.commit()?;
        Ok(rows)
    }
    pub fn deliveries(
        &self,
        chat: Option<i64>,
        source: Option<&str>,
        id: Option<i64>,
    ) -> Result<Vec<Value>> {
        self.db().prepare("SELECT d.id,d.source,d.chat,d.agent,d.body,d.run,coalesce(r.status,d.state),d.created,t.receipt,t.error,r.error,d.project FROM session_deliveries d LEFT JOIN runs r ON d.run=r.id LEFT JOIN run_returns t ON t.run=d.run AND t.attempt=(SELECT max(attempt) FROM run_returns WHERE run=d.run)
 WHERE NOT EXISTS (SELECT 1 FROM task_runs WHERE run=d.run) AND (?1 IS NULL OR d.chat=?1) AND (?2 IS NULL OR d.source=?2) AND (?3 IS NULL OR d.id=?3) AND d.body IS NOT NULL AND (?1 IS NULL OR (d.run IS NULL AND d.state NOT IN ('replaced','expired','stale') AND (d.expires IS NULL OR d.expires>unixepoch()))) ORDER BY d.id DESC LIMIT 128")?.query_map(params![chat,source,id],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"project":r.get::<_,Option<i64>>(11)?,"source":r.get::<_,String>(1)?,"chat":r.get::<_,i64>(2)?,"agent":r.get::<_,i64>(3)?,"text":r.get::<_,String>(4)?,"run":r.get::<_,Option<i64>>(5)?,"status":r.get::<_,String>(6)?,"created":r.get::<_,i64>(7)?,"returned":r.get::<_,Option<i64>>(8)?,"return_error":r.get::<_,Option<String>>(9)?,"error":r.get::<_,Option<String>>(10)?})))?.collect()
    }
    pub fn pending_returns(&self) -> Result<Vec<PendingReturn>> {
        self.db().prepare("SELECT t.run,t.attempt,d.source,d.project,t.target,t.outcome,coalesce(t.summary,''),r.detached,d.chat,d.agent,r.workspace_id FROM run_returns t JOIN session_deliveries d ON d.run=t.run JOIN runs r ON r.id=t.run WHERE t.receipt IS NULL AND t.outcome IS NOT NULL AND t.due BETWEEN 0 AND unixepoch() ORDER BY t.run,t.attempt LIMIT 32")?.query_map([],|r|Ok(PendingReturn{run:r.get(0)?,attempt:r.get(1)?,source:r.get(2)?,project:r.get(3)?,target:r.get(4)?,outcome:r.get(5)?,summary:r.get(6)?,detached:r.get(7)?,chat:r.get(8)?,agent:r.get(9)?,workspace:r.get(10)?}))?.collect()
    }
    pub fn finish_return(
        &self,
        item: &PendingReturn,
        id: Option<i64>,
        error: Option<String>,
        retry: bool,
    ) -> Result<()> {
        self.db().execute("UPDATE run_returns SET receipt=?,error=?,due=CASE WHEN ? AND tries<8 THEN unixepoch()+(1<<tries) ELSE -1 END,tries=tries+1 WHERE run=? AND attempt=? AND receipt IS NULL",params![id,error,retry,item.run,item.attempt])?;
        Ok(())
    }
    pub fn add_trigger(&self, source: &str, config: &Value, due: Option<i64>) -> Result<i64> {
        self.db().query_row(
            "INSERT INTO trigger_plans(source,config,due) VALUES(?,?,?) RETURNING id",
            params![source, config, due],
            |r| r.get(0),
        )
    }
    pub fn trigger_plans(&self, source: Option<&str>) -> Result<Vec<Value>> {
        self.db().prepare("SELECT id,source,config,due,error FROM trigger_plans WHERE ?1 IS NULL OR (source=?1 AND (due IS NULL OR due BETWEEN 1 AND unixepoch())) ORDER BY id")?.query_map([source],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"source":r.get::<_,String>(1)?,"config":r.get::<_,Value>(2)?,"due":r.get::<_,Option<i64>>(3)?,"error":r.get::<_,Option<String>>(4)?})))?.collect()
    }
    pub fn remove_trigger(&self, id: i64) -> Result<()> {
        self.db()
            .execute("DELETE FROM trigger_plans WHERE id=?", [id])?;
        Ok(())
    }
    pub fn advance_trigger(&self, id: i64, due: Option<i64>, error: Option<String>) -> Result<()> {
        self.db().execute(
            "UPDATE trigger_plans SET due=?,error=? WHERE id=?",
            params![due, error, id],
        )?;
        Ok(())
    }
}
