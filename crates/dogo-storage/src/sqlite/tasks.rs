//! 插件项目记录及其私有任务会话。记录体由插件解释，任务归属、修订号和公开交付物由宿主管理。
use super::{DeliveryWrite, SqliteStore};
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS task_plans(
            source TEXT NOT NULL, plan TEXT NOT NULL,
            owner INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            project INTEGER NOT NULL, title TEXT NOT NULL, body TEXT NOT NULL,
            revision INTEGER NOT NULL, active INTEGER NOT NULL, modified INTEGER NOT NULL,
            PRIMARY KEY(source,plan)
        );
        CREATE INDEX IF NOT EXISTS task_project ON task_plans(source,project,modified);
        CREATE INDEX IF NOT EXISTS task_active ON task_plans(source,active);
        CREATE TABLE IF NOT EXISTS task_candidates(
            source TEXT NOT NULL,plan TEXT NOT NULL,version TEXT NOT NULL,changes TEXT NOT NULL,
            PRIMARY KEY(source,plan,version),
            FOREIGN KEY(source,plan) REFERENCES task_plans(source,plan) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS task_runs(
            run INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
            source TEXT NOT NULL, plan TEXT NOT NULL, slot TEXT NOT NULL,
            spec TEXT NOT NULL, answer TEXT, changes TEXT,
            FOREIGN KEY(source,plan) REFERENCES task_plans(source,plan) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS task_results ON task_runs(source,plan,slot);
        CREATE TRIGGER IF NOT EXISTS task_detach AFTER UPDATE OF project_id ON conversations
        WHEN OLD.project_id IS NOT NEW.project_id BEGIN
          UPDATE task_plans SET active=0 WHERE owner=NEW.id;
          UPDATE runs SET detached=1 WHERE conversation_id=NEW.id AND id IN (SELECT run FROM task_runs);
        END;"
    )
}

pub struct PlanWrite<'a> {
    pub source: &'a str,
    pub key: &'a str,
    pub owner: i64,
    pub project: i64,
    pub title: &'a str,
    pub body: &'a str,
    pub revision: i64,
    pub active: bool,
}

pub struct TaskBinding<'a> {
    pub plan: &'a str,
    pub slot: &'a str,
    pub spec: &'a Value,
}

// 与投递、创建运行共用事务。普通聊天不可直接发送到这种子会话。
pub(super) fn task_chat(
    tx: &Connection,
    d: &DeliveryWrite<'_>,
    task: &TaskBinding<'_>,
) -> Result<i64> {
    let owner: i64 = tx.query_row(
        "SELECT p.owner FROM task_plans p JOIN conversations c ON c.id=p.owner
         JOIN agents a ON a.id=?4 AND NOT a.deleted
         WHERE p.source=?1 AND p.plan=?2 AND p.active AND p.project=?3
         AND c.project_id=p.project AND NOT c.archived AND c.parent_conversation_id IS NULL",
        params![d.source, task.plan, d.project, d.agent],
        |r| r.get(0),
    )?;
    if let Some(chat) = d.chat {
        return tx.query_row(
            "SELECT c.id FROM conversations c JOIN runs r ON r.conversation_id=c.id
             JOIN task_runs t ON t.run=r.id WHERE c.id=?1 AND c.project_id=?2
             AND c.parent_conversation_id=?3 AND c.default_agent_id=?4 AND NOT c.archived
             AND NOT r.detached AND t.source=?5 AND t.plan=?6 AND t.slot=?7
             AND json_extract(t.spec,'$.model')=json_extract(?8,'$.model') LIMIT 1",
            params![
                chat, d.project, owner, d.agent, d.source, task.plan, task.slot, task.spec
            ],
            |r| r.get(0),
        );
    }
    tx.query_row(
        "INSERT INTO conversations(parent_conversation_id,parent_call_id,default_agent_id,project_id,title)
         VALUES(?,?,?,?,?) RETURNING id",
        params![owner,format!("task:{}",d.key),d.agent,d.project,d.title],|r|r.get(0))
}

impl SqliteStore {
    pub fn save_plan(&self, p: PlanWrite<'_>) -> Result<Option<i64>> {
        let db = self.db();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as i64;
        if p.revision == 0 {
            db.query_row(
                "INSERT INTO task_plans(source,plan,owner,project,title,body,revision,active,modified)
                 SELECT ?1,?2,id,project_id,?5,?6,1,?7,?8 FROM conversations
                 WHERE id=?3 AND project_id=?4 AND parent_conversation_id IS NULL AND NOT archived
                 ON CONFLICT DO NOTHING RETURNING revision",
                params![p.source,p.key,p.owner,p.project,p.title,p.body,p.active,now],|r|r.get(0)).optional()
        } else {
            db.query_row(
                "UPDATE task_plans SET title=?5, body=?6, revision=revision+1, active=?7, modified=?8
                 WHERE source=?1 AND plan=?2 AND owner=?3 AND project=?4 AND revision=?9
                 AND EXISTS(SELECT 1 FROM conversations WHERE id=?3 AND project_id=?4 AND NOT archived)
                 RETURNING revision",
                params![p.source,p.key,p.owner,p.project,p.title,p.body,p.active,now,p.revision],|r|r.get(0)).optional()
        }
    }

    pub fn task_plans(&self, source: &str, project: Option<i64>) -> Result<Vec<Value>> {
        self.db().prepare(
            "SELECT p.plan,p.owner,p.title,p.modified,p.active,p.revision,c.title FROM task_plans p
             JOIN conversations c ON c.id=p.owner AND p.project=c.project_id WHERE p.source=?1
             AND ((?2 IS NULL AND p.active) OR p.project=?2) AND NOT c.archived
             ORDER BY p.modified DESC")?
            .query_map(params![source,project],|r| Ok(json!({"id":r.get::<_,String>(0)?,
                "owner":r.get::<_,i64>(1)?, "title":r.get::<_,String>(2)?, "modified":r.get::<_,i64>(3)?,
                "active":r.get::<_,bool>(4)?, "revision":r.get::<_,i64>(5)?, "origin":r.get::<_,Option<String>>(6)?})))?.collect()
    }

    pub fn task_plan(
        &self,
        source: &str,
        owner: i64,
        project: i64,
        key: &str,
    ) -> Result<(i64, String)> {
        self.db().query_row(
            "SELECT revision,body FROM task_plans WHERE source=? AND owner=? AND project=? AND plan=?",
            params![source,owner,project,key], |r|Ok((r.get(0)?,r.get(1)?)))
    }

    pub fn task_spec(&self, run: i64) -> Result<Option<Value>> {
        self.db()
            .query_row("SELECT spec FROM task_runs WHERE run=?", [run], |r| {
                r.get(0)
            })
            .optional()
    }

    pub fn task_changes(&self, run: i64, changes: &Value) -> Result<()> {
        if self.db().execute(
            "UPDATE task_runs SET changes=?2 WHERE run=?1 AND answer IS NULL",
            params![run, changes],
        )? != 1
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    /// 用公开答案做模型材料。SQLite 按字符截取，避免把整条回复和文件差异带入当前回合。
    pub fn task_excerpt(
        &self,
        source: &str,
        owner: i64,
        plan: &str,
        run: i64,
        offset: usize,
    ) -> Result<(String, usize)> {
        self.db().query_row(
            "SELECT substr(t.answer,?5+1,4096),length(t.answer)
             FROM task_runs t JOIN runs r ON r.id=t.run JOIN task_plans p ON p.source=t.source AND p.plan=t.plan
             JOIN conversations c ON c.id=p.owner AND c.project_id=p.project
             WHERE t.source=?1 AND p.owner=?2 AND t.plan=?3 AND t.run=?4 AND NOT r.detached
             AND NOT c.archived AND r.status='succeeded' AND t.answer IS NOT NULL",
            params![source,owner,plan,run,offset as i64],|r|Ok((r.get(0)?,r.get::<_,i64>(1)? as usize)))
    }

    pub fn task_deltas(&self, source: &str, owner: i64, plan: &str, run: i64) -> Result<Value> {
        self.db().query_row(
            "SELECT t.changes FROM task_runs t JOIN runs r ON r.id=t.run JOIN task_plans p ON p.source=t.source AND p.plan=t.plan
             WHERE t.source=?1 AND p.owner=?2 AND t.plan=?3 AND t.run=?4 AND NOT r.detached AND r.status='succeeded'
             AND t.changes IS NOT NULL", params![source,owner,plan,run], |r| r.get(0))
    }

    pub fn has_active_plan(&self, owner: i64) -> Result<bool> {
        self.db().query_row("SELECT EXISTS(SELECT 1 FROM task_plans WHERE owner=?1 AND active)
            OR EXISTS(SELECT 1 FROM conversations c JOIN runs r ON r.conversation_id=c.id
                      WHERE c.parent_conversation_id=?1 AND r.status IN ('queued','running','stopping'))",
            [owner],|r|r.get(0))
    }

    // 差异可能包含完整大文件，只在切到变更页时读取，不能随每次进度刷新反复解码。
    pub fn keep_candidate(
        &self,
        source: &str,
        owner: i64,
        plan: &str,
        version: &str,
        changes: &[crate::workspace::Delta],
    ) -> Result<()> {
        let body = serde_json::to_string(changes)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        self.db().execute(
            "INSERT OR IGNORE INTO task_candidates(source,plan,version,changes)
            SELECT source,plan,?4,?5 FROM task_plans WHERE source=?1 AND owner=?2 AND plan=?3",
            params![source, owner, plan, version, body],
        )?;
        Ok(())
    }

    pub fn candidate_changes(
        &self,
        source: &str,
        owner: i64,
        plan: &str,
        version: &str,
    ) -> Result<Value> {
        self.db().query_row("SELECT t.changes FROM task_candidates t JOIN task_plans p ON t.source=p.source AND t.plan=p.plan
            WHERE t.source=?1 AND p.owner=?2 AND t.plan=?3 AND t.version=?4",params![source,owner,plan,version],|r|r.get(0))
    }

    pub fn task_outcome(&self, source: &str, owner: i64, plan: &str, run: i64) -> Result<Value> {
        let db = self.db();
        let mut result:Value = db.query_row(
            "SELECT r.conversation_id,r.status,r.error,t.answer,r.agent_id
             FROM task_runs t JOIN runs r ON r.id=t.run JOIN task_plans p ON p.source=t.source AND p.plan=t.plan
             WHERE t.source=?1 AND p.owner=?2 AND t.plan=?3 AND t.run=?4 AND NOT r.detached",
            params![source,owner,plan,run], |r| Ok(json!({
                "run":run,"chat":r.get::<_,i64>(0)?,"state":r.get::<_,String>(1)?,"error":r.get::<_,Option<String>>(2)?,
                "answer":r.get::<_,Option<String>>(3)?,"agent":r.get::<_,i64>(4)?
            })))?;
        let steps:Vec<Value> = db.prepare("SELECT name,status,detail FROM run_steps WHERE run_id=? AND kind='tool' ORDER BY id DESC LIMIT 80")?
            .query_map([run], |r| {
                let detail: Option<String> = r.get(2)?;
                let path = detail.and_then(|s|serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["path"].as_str().map(str::to_owned));
                Ok(json!({"name":r.get::<_,String>(0)?,"state":r.get::<_,String>(1)?,"path":path}))
            })?.collect::<Result<_>>()?;
        let reads=db.prepare(
            "SELECT DISTINCT json_extract(detail,'$.path') FROM run_steps
             WHERE run_id=? AND name IN ('read_file','read_task_change') AND status='completed' AND json_valid(detail)
             AND json_type(detail,'$.path')='text'")?
            .query_map([run],|row|row.get::<_,String>(0))?.collect::<Result<Vec<_>>>()?;
        result["reads"] = json!(reads);
        result["steps"] = Value::Array(steps.into_iter().rev().collect());
        Ok(result)
    }
}
