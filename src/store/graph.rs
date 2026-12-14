//! The plan and child receipts survive the scheduler. Only queued nodes may be edited.
use super::SqliteStore;
use crate::agent::Stage;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS task_nodes(
        run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL, stage TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
        status TEXT NOT NULL DEFAULT 'waiting', stop INTEGER NOT NULL DEFAULT 0,
        reason TEXT, feedback TEXT NOT NULL DEFAULT '', attempt INTEGER NOT NULL DEFAULT 0,
        fingerprint TEXT, result TEXT, step_id INTEGER, PRIMARY KEY(run_id,ordinal));
        CREATE TABLE IF NOT EXISTS node_attempts(
        id INTEGER PRIMARY KEY AUTOINCREMENT, run_id INTEGER NOT NULL, ordinal INTEGER NOT NULL,
        attempt INTEGER NOT NULL, status TEXT NOT NULL, reason TEXT, step_id INTEGER,
        started TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, finished TEXT, answer TEXT, chat_id INTEGER,
        FOREIGN KEY(run_id,ordinal) REFERENCES task_nodes(run_id,ordinal) ON DELETE CASCADE);
        CREATE INDEX IF NOT EXISTS attempt_run ON node_attempts(run_id,ordinal);
        UPDATE task_nodes SET status='interrupted',reason='上次进程退出' WHERE status='running';
        UPDATE node_attempts SET status='interrupted',finished=CURRENT_TIMESTAMP WHERE status='running';")?;
    if !db.column_exists(None, "task_nodes", "question")? {
        db.execute_batch("ALTER TABLE task_nodes ADD COLUMN question TEXT")?;
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Node {
    pub number: usize,
    pub stage: Stage,
    pub revision: i64,
    pub status: String,
    pub stop: bool,
    pub feedback: String,
    pub attempt: i64,
    pub reason: Option<String>,
}

fn read(db: &Connection, run: i64) -> Result<Vec<Node>> {
    db.prepare("SELECT ordinal,stage,revision,status,stop,feedback,attempt,reason FROM task_nodes WHERE run_id=? ORDER BY ordinal")?.query_map([run],|r|{
        let stage:Value=r.get(1)?;
        Ok(Node{number:r.get::<_,u32>(0)? as usize,stage:serde_json::from_value(stage).map_err(|_|rusqlite::Error::InvalidQuery)?,
            revision:r.get(2)?,status:r.get(3)?,stop:r.get(4)?,feedback:r.get(5)?,attempt:r.get(6)?,reason:r.get(7)?})
    })?.collect()
}

impl SqliteStore {
    pub(crate) fn nodes(&self, run: i64) -> Result<Vec<Node>> {
        read(&self.db(), run)
    }

    pub(crate) fn start_graph(&self, run: i64, plan: &[Stage]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if read(&tx, run)?.is_empty() {
            for (i, stage) in plan.iter().enumerate() {
                tx.execute(
                    "INSERT INTO task_nodes(run_id,ordinal,stage) VALUES(?,?,?)",
                    params![run, (i + 1) as i64, json!(stage)],
                )?;
            }
        }
        tx.execute("UPDATE task_nodes SET status='waiting',question=NULL,stop=0,reason=NULL WHERE run_id=? AND status IN ('interrupted','stopped','failed','blocked')",[run])?;
        tx.commit()
    }

    pub(crate) fn node_result(&self, run: i64, n: usize, base: &str) -> Result<Option<Value>> {
        self.db().query_row("SELECT result FROM task_nodes WHERE run_id=? AND ordinal=? AND fingerprint=? AND status='completed' AND result IS NOT NULL",params![run,n as i64,base],|r|r.get(0)).optional()
    }

    pub(crate) fn start_node(&self, run: i64, node: &Node, step: i64, base: &str) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let n = node.number as i64;
        let started=tx.execute("UPDATE task_nodes SET status='running',step_id=?3,attempt=attempt+1,reason=NULL,revision=revision+1,fingerprint=?4,result=NULL
            WHERE run_id=?1 AND ordinal=?2 AND revision=?5 AND stop=0 AND status IN ('waiting','completed')",params![run,n,step,base,node.revision])?;
        if started != 1 {
            return Ok(false);
        }
        tx.execute("INSERT INTO node_attempts(run_id,ordinal,attempt,status,step_id) VALUES(?,?,?,'running',?)",params![run,n,node.attempt+1,step])?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn finish_node(
        &self,
        run: i64,
        n: usize,
        status: &str,
        reason: Option<&str>,
        child: Option<Value>,
    ) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let number = n as i64;
        if status == "completed"
            && tx.query_row(
                "SELECT stop FROM task_nodes WHERE run_id=? AND ordinal=?",
                params![run, number],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(false);
        }
        let result = child.as_ref().unwrap_or(&Value::Null);
        tx.execute("UPDATE node_attempts SET status=?,reason=?,finished=CURRENT_TIMESTAMP,answer=?,chat_id=? WHERE run_id=? AND ordinal=? AND status='running'",
            params![status,reason,result["answer"].as_str(),result["id"].as_i64(),run,number])?;
        tx.execute("UPDATE task_nodes SET question=NULL,status=?,reason=?,result=?,revision=revision+1 WHERE run_id=? AND ordinal=?",
            params![status,reason,child,run,number])?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn ask_node(&self, run: i64, n: usize, q: &str) -> Result<String> {
        self.db().query_row("UPDATE task_nodes SET question=?,revision=revision+1 WHERE run_id=? AND ordinal=? AND status='running' RETURNING feedback",params![q,run,n as i64],|r|r.get(0))
    }

    pub(crate) fn node_signal(&self, run: i64, n: usize) -> Result<(bool, String)> {
        self.db().query_row(
            "SELECT stop,feedback FROM task_nodes WHERE run_id=? AND ordinal=?",
            params![run, n as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub(crate) fn graph_view(&self, chat: i64, run: i64) -> Result<Value> {
        let db = self.db();
        let status: String = db.query_row(
            "SELECT status FROM runs WHERE id=? AND conversation_id=?",
            params![run, chat],
            |r| r.get(0),
        )?;
        let list = read(&db, run)?;
        let plan = list.iter().map(|n| n.stage.clone()).collect::<Vec<_>>();
        let deps = Stage::graph(&plan).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut nodes = vec![];
        for (n, edges) in list.iter().zip(deps) {
            let history=db.prepare("SELECT id,attempt,status,reason,started,finished,chat_id,answer FROM node_attempts WHERE run_id=? AND ordinal=? ORDER BY id")?.query_map(params![run,n.number as i64],|r|Ok(json!({
                "id":r.get::<_,i64>(0)?,"attempt":r.get::<_,i64>(1)?,"status":r.get::<_,String>(2)?,
                "reason":r.get::<_,Option<String>>(3)?,"started":r.get::<_,String>(4)?,"finished":r.get::<_,Option<String>>(5)?,
                "conversation_id":r.get::<_,Option<i64>>(6)?,"answer":r.get::<_,Option<String>>(7)?
            })))?.collect::<Result<Vec<_>>>()?;
            let question: Option<String> = db.query_row(
                "SELECT question FROM task_nodes WHERE run_id=? AND ordinal=?",
                params![run, n.number as i64],
                |r| r.get(0),
            )?;
            nodes.push(json!({"question":question,"id":n.number,"stage":n.stage,"revision":n.revision,"status":n.status,"attempt":n.attempt,"reason":n.reason,
                "dependencies":edges.iter().map(|i|i+1).collect::<Vec<_>>(),
                "waiting_for":edges.iter().filter(|i|list[**i].status!="completed").map(|i|i+1).collect::<Vec<_>>(),
                "feedback":n.feedback,"history":history}));
        }
        Ok(json!({"run_id":run,"status":status,"nodes":nodes}))
    }

    pub(crate) fn graph_action(
        &self,
        chat: i64,
        run: i64,
        n: usize,
        revision: i64,
        action: &str,
        stage: Option<Stage>,
        feedback: &str,
    ) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let open:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id=? AND conversation_id=? AND status='running')",params![run,chat],|r|r.get(0))?;
        if !open {
            return Ok(false);
        }
        let list = read(&tx, run)?;
        if !list
            .iter()
            .any(|node| matches!(node.status.as_str(), "running" | "waiting"))
        {
            return Ok(false);
        }
        let number = n as i64;
        let changed=match action{
            "append"|"edit"=>{
                let Some(stage)=stage else{return Ok(false)};
                let mut plan=list.iter().map(|v|v.stage.clone()).collect::<Vec<_>>();
                if action=="append" && n==plan.len()+1 && n<=8{
                    plan.push(stage.clone());
                }else if action=="edit" && (1..=plan.len()).contains(&n) && list[n-1].status=="waiting" && list[n-1].revision==revision{
                    plan[n-1]=stage.clone();
                }else{return Ok(false)}
                if Stage::graph(&plan).is_err(){return Ok(false)}
                tx.execute("INSERT INTO task_nodes(run_id,ordinal,stage) VALUES(?,?,?) ON CONFLICT(run_id,ordinal) DO UPDATE SET stage=excluded.stage,revision=revision+1",
                    params![run,number,json!(stage)])?
            }
            "stop"=>tx.execute("UPDATE task_nodes SET stop=1,revision=revision+1 WHERE run_id=? AND ordinal=? AND revision=? AND status IN ('running','waiting')",params![run,number,revision])?,
            "feedback" if !feedback.is_empty() && feedback.len()<=4096=>tx.execute("UPDATE task_nodes SET question=NULL,feedback=feedback||char(10)||?,revision=revision+1 WHERE run_id=? AND ordinal=? AND revision=? AND status IN ('running','waiting') AND length(feedback)<16000",params![feedback,run,number,revision])?,
            _=>0,
        };
        tx.commit()?;
        Ok(changed == 1)
    }
}
