use super::SqliteStore;
use rusqlite::{Connection, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS runs (
        id INTEGER PRIMARY KEY AUTOINCREMENT, conversation_id INTEGER NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        agent_id INTEGER NOT NULL, workspace_id INTEGER, input TEXT NOT NULL, status TEXT NOT NULL,
        error TEXT, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
        CREATE INDEX IF NOT EXISTS runs_history ON runs(conversation_id,id);
        CREATE TABLE IF NOT EXISTS run_steps (
        id INTEGER PRIMARY KEY, run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
        agent_id INTEGER NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, status TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS workflow_proposals (
            id INTEGER PRIMARY KEY, step_id INTEGER NOT NULL REFERENCES run_steps(id) ON DELETE CASCADE,
            path TEXT NOT NULL, base TEXT, proposed TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS proposal_steps ON workflow_proposals(step_id);
        CREATE INDEX IF NOT EXISTS steps_history ON run_steps(run_id,id);")?;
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
    Ok(())
}

impl SqliteStore {
    pub(crate) fn create_run(
        &self,
        conversation: i64,
        agent: i64,
        workspace: Option<i64>,
        input: &str,
    ) -> Result<i64> {
        self.db().query_row(
            "INSERT INTO runs(conversation_id,agent_id,workspace_id,input,status)
            VALUES (?1,?2,?3,?4,'queued') RETURNING id",
            params![conversation, agent, workspace, input],
            |row| row.get(0),
        )
    }
    pub(crate) fn interrupt_abandoned_runs(&self) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("UPDATE run_steps SET status=CASE WHEN status='awaiting_approval' THEN 'not_executed' WHEN kind='tool' THEN 'unknown' ELSE 'interrupted' END WHERE status IN ('started','awaiting_approval')", [])?;
        tx.execute(
            "UPDATE runs SET status='interrupted', error='上次服务已退出，任务未重放'
            WHERE status IN ('running','queued','stopping')",
            [],
        )?;
        tx.commit()
    }

    pub(crate) fn set_run_status(&self, run: i64, status: &str, error: Option<&str>) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if matches!(status, "cancelled" | "failed") {
            tx.execute("UPDATE run_steps SET status=CASE WHEN status='awaiting_approval' THEN 'not_executed' WHEN kind='tool' THEN 'unknown' ELSE 'interrupted' END
                WHERE run_id=?1 AND status IN ('started','awaiting_approval')", [run])?;
        }
        tx.execute(
            "UPDATE runs SET status=?2,error=?3 WHERE id=?1",
            params![run, status, error],
        )?;
        tx.commit()
    }
    pub(crate) fn begin_step(
        &self,
        run: i64,
        agent: i64,
        kind: &str,
        name: &str,
        call_id: Option<&str>,
        detail: Option<&str>,
    ) -> Result<i64> {
        self.db().query_row("INSERT INTO run_steps(run_id,agent_id,kind,name,status,call_id,detail) VALUES (?1,?2,?3,?4,CASE WHEN ?4='run_command' AND ?3='tool' THEN 'awaiting_approval' ELSE 'started' END,?5,?6) RETURNING id",
            params![run,agent,kind,name,call_id,detail], |row|row.get(0))
    }
    pub(crate) fn start_command(&self, step: i64, automatic: bool) -> Result<()> {
        self.db().execute(
            "UPDATE run_steps SET status='started', detail=json_set(detail,'$.approval',?2) WHERE id=?1",
            params![step, if automatic { "automatic" } else { "manual" }],
        )?;
        Ok(())
    }
    pub(crate) fn update_step(&self, step: i64, status: &str, result: Option<&str>) -> Result<()> {
        self.db().execute(
            "UPDATE run_steps SET status=?2,result=?3 WHERE id=?1",
            params![step, status, result],
        )?;
        Ok(())
    }
    pub(crate) fn save_proposals(
        &self,
        step: i64,
        batch: &crate::tools::WorkspaceBatch,
        changes: &[crate::tools::Proposal],
    ) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        for change in changes {
            tx.execute(
                "INSERT INTO workflow_proposals(step_id,path,base,proposed) VALUES(?1,?2,?3,?4)",
                params![
                    step,
                    change.path.to_string_lossy(),
                    batch.base(&change.path),
                    change.content
                ],
            )?;
        }
        tx.commit()
    }

    pub(crate) fn clear_proposals(&self, steps: &[i64]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        for id in steps {
            tx.execute("DELETE FROM workflow_proposals WHERE step_id=?1", [id])?;
        }
        tx.commit()
    }

    pub(crate) fn proposals(
        &self,
        conversation: i64,
        run: i64,
        proposal: Option<i64>,
    ) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare("SELECT p.id,p.path,s.agent_id,json_extract(s.detail,'$.stage'),
            CASE WHEN ?3 IS NOT NULL THEN p.base END, CASE WHEN ?3 IS NOT NULL THEN p.proposed END
            FROM workflow_proposals p JOIN run_steps s ON s.id=p.step_id JOIN runs r ON r.id=s.run_id
            WHERE r.conversation_id=?1 AND r.id=?2 AND (?3 IS NULL OR p.id=?3) ORDER BY s.id,p.id")?;
        query.query_map(params![conversation,run,proposal], |r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"path":r.get::<_,String>(1)?,"agent_id":r.get::<_,i64>(2)?,
            "stage":r.get::<_,i64>(3)?,"base":r.get::<_,Option<String>>(4)?,"proposed":r.get::<_,Option<String>>(5)?
        })))?.collect()
    }

    /// Only active runs, without full histories, model input or command output.
    pub(crate) fn activity(&self) -> Result<Vec<Value>> {
        let db = self.db();
        let mut query=db.prepare(
            "SELECT r.id,r.conversation_id,r.status,coalesce(c.title,substr(r.input,1,60)),
              c.default_agent_id,c.project_id,coalesce(s.agent_id,r.agent_id),s.kind,s.name,s.status,
              (SELECT json_extract(stage.detail,'$.stage') FROM run_steps stage WHERE stage.run_id=r.id
               AND stage.name='workflow_stage' AND stage.kind='tool' AND stage.status='started' ORDER BY stage.id DESC LIMIT 1),
              (SELECT json_group_array(stage.agent_id) FROM run_steps stage WHERE stage.run_id=r.id
               AND stage.name='workflow_stage' AND stage.kind='tool' AND stage.status='started')
             FROM runs r JOIN conversations c ON c.id=r.conversation_id
             LEFT JOIN run_steps s ON s.id=(SELECT max(last.id) FROM run_steps last WHERE last.run_id=r.id)
             WHERE r.status IN ('running','stopping','queued') ORDER BY r.id")?;
        query.query_map([],|row|Ok(json!({
            "id":row.get::<_,i64>(0)?, "status":row.get::<_,String>(2)?,
            "chat":{"id":row.get::<_,i64>(1)?,"title":row.get::<_,String>(3)?,
                    "default_agent_id":row.get::<_,i64>(4)?,"project_id":row.get::<_,Option<i64>>(5)?},
            "agent_id":row.get::<_,i64>(6)?, "kind":row.get::<_,Option<String>>(7)?,
            "name":row.get::<_,Option<String>>(8)?, "pending":row.get::<_,Option<String>>(9)?.as_deref()==Some("awaiting_approval"),
            "stage":row.get::<_,Option<i64>>(10)?, "participants":row.get::<_,Value>(11)?
        })))?.collect()
    }

    pub(crate) fn runs(&self, conversation: i64, desktop: bool) -> Result<Vec<Value>> {
        let db = self.db();
        let mut steps = db.prepare(
            "SELECT agent_id,kind,name,status,call_id,detail,result
             FROM run_steps WHERE run_id=?1 ORDER BY id",
        )?;
        let mut runs = db.prepare(
            "SELECT id,agent_id,workspace_id,input,status,error
             ,EXISTS(SELECT 1 FROM workflow_proposals p JOIN run_steps s ON p.step_id=s.id WHERE s.run_id=runs.id)
             FROM runs WHERE conversation_id=?1 ORDER BY id",
        )?;
        runs.query_map([conversation], |row| {
            let id: i64 = row.get(0)?;
            let entries = steps.query_map([id], |step| {
                let mut record = json!({
                    "agent_id": step.get::<_,i64>(0)?, "kind": step.get::<_,String>(1)?,
                    "name": step.get::<_,String>(2)?, "status": step.get::<_,String>(3)?,
                    "call_id": step.get::<_,Option<String>>(4)?,
                });
                if desktop {
                    record["detail"] = step.get::<_,Option<String>>(5)?.into();
                    record["result"] = step.get::<_,Option<String>>(6)?.into();
                }
                Ok(record)
            })?.collect::<Result<Vec<_>>>()?;
            Ok(json!({
                "id": id, "agent_id": row.get::<_,i64>(1)?, "workspace_id": row.get::<_,Option<i64>>(2)?,
                "message": row.get::<_,String>(3)?, "status": row.get::<_,String>(4)?,
                "error": row.get::<_,Option<String>>(5)?, "steps": entries, "has_proposals":desktop && row.get::<_,bool>(6)?
            }))
        })?.collect()
    }
}
