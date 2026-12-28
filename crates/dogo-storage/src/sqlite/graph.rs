//! The plan and child receipts survive the scheduler. Only queued nodes may be edited.
use super::SqliteStore;
use crate::agent::Stage;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};
mod review;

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
        CREATE INDEX IF NOT EXISTS attempt_run ON node_attempts(run_id,ordinal);")?;
    if !db.column_exists(None, "task_nodes", "question")? {
        db.execute_batch("ALTER TABLE task_nodes ADD COLUMN question TEXT")?;
    }
    if !db.column_exists(None, "task_nodes", "review_draft")? {
        db.execute_batch("ALTER TABLE task_nodes ADD COLUMN review_draft TEXT")?;
    }
    if !db.column_exists(None, "runs", "message_position")? {
        db.execute_batch("ALTER TABLE runs ADD COLUMN message_position INTEGER")?;
    }
    db.execute_batch("CREATE INDEX IF NOT EXISTS conversation_run_position ON runs(conversation_id,message_position);
        CREATE TABLE IF NOT EXISTS promoted_roles (
        run_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, agent_id INTEGER NOT NULL REFERENCES agents(id),
        PRIMARY KEY(run_id,ordinal), FOREIGN KEY(run_id,ordinal) REFERENCES task_nodes(run_id,ordinal) ON DELETE CASCADE)")?;
    Ok(())
}

pub(super) fn recover(db: &Connection) -> Result<()> {
    db.execute_batch("UPDATE task_nodes SET status='interrupted',reason='上次进程退出' WHERE status='running';
        UPDATE node_attempts SET status='interrupted',finished=CURRENT_TIMESTAMP WHERE status='running';")
}

#[derive(Clone)]
pub struct Node {
    pub number: usize,
    pub stage: Stage,
    pub revision: i64,
    pub status: String,
    pub stop: bool,
    pub feedback: String,
    pub attempt: i64,
    pub reason: Option<String>,
    pub revising: bool,
}

/// 运行中的节点修改以序号与修订号定位。授权由运行服务检查，状态与版本在事务内核对。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphAction {
    id: usize,
    #[serde(default)]
    revision: i64,
    action: String,
    pub stage: Option<Stage>,
    #[serde(default)]
    feedback: String,
}

impl GraphAction {
    fn validated_stage(&self, nodes: &[Node]) -> Option<&Stage> {
        let stage = self.stage.as_ref()?;
        let mut plan = nodes.iter().map(|n| n.stage.clone()).collect::<Vec<_>>();
        match self.action.as_str() {
            "append" if self.id == plan.len() + 1 && self.id <= 8 => plan.push(stage.clone()),
            "edit" => {
                let index = self.id.checked_sub(1)?;
                let node = nodes.get(index)?;
                if node.status != "waiting" || node.revision != self.revision {
                    return None;
                }
                plan[index] = stage.clone();
            }
            _ => return None,
        }
        Stage::graph(&plan).ok()?;
        Some(stage)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rework {
    pub id: usize,
    pub revision: i64,
    pub feedback: String,
}

/// The user can invalidate one branch of an interrupted graph. All prior
/// attempts are retained as evidence, including the one being superseded.
pub(super) fn rework(db: &Connection, run: i64, request: &Rework) -> Result<bool> {
    reset_branch(db, run, request, false)
}

fn reset_branch(db: &Connection, run: i64, request: &Rework, retain_draft: bool) -> Result<bool> {
    let list = read(db, run)?;
    let Some(target) = list
        .iter()
        .find(|n| n.number == request.id && n.revision == request.revision)
    else {
        return Ok(false);
    };
    let note = request.feedback.trim();
    if target.attempt == 0
        || note.is_empty()
        || note.len() > 4096
        || (!retain_draft && target.feedback.len() + note.len() > 16384)
    {
        return Ok(false);
    }
    let plan = list.iter().map(|n| n.stage.clone()).collect::<Vec<_>>();
    let edges = Stage::graph(&plan).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut reset = std::collections::BTreeSet::new();
    for (idx, parents) in edges.iter().enumerate() {
        if idx + 1 == request.id || parents.iter().any(|p| reset.contains(p)) {
            reset.insert(idx);
            // User feedback persists. Model advice belongs only to the draft
            // that was actually reviewed and never becomes user feedback.
            let target = idx + 1 == request.id;
            let feedback = if target && !retain_draft {
                format!("\n返工要求 · {note}")
            } else {
                String::new()
            };
            let review = (target && retain_draft).then_some(note);
            db.execute("UPDATE task_nodes SET status='waiting',question=NULL,reason=NULL,stop=0,revision=revision+1,
                review_draft=CASE WHEN ?4 IS NOT NULL THEN json_object('base',fingerprint,'changes',json_extract(result,'$.changes'),'notes',?4) END,
                result=NULL,fingerprint=NULL,feedback=feedback||?3 WHERE run_id=?1 AND ordinal=?2",
                params![run,(idx+1) as i64,feedback,review])?;
        }
    }
    Ok(true)
}

fn read(db: &Connection, run: i64) -> Result<Vec<Node>> {
    db.prepare("SELECT ordinal,stage,revision,status,stop,feedback,attempt,reason,review_draft IS NOT NULL FROM task_nodes WHERE run_id=? ORDER BY ordinal")?.query_map([run],|r|{
        let stage:Value=r.get(1)?;
        Ok(Node{number:r.get::<_,u32>(0)? as usize,stage:serde_json::from_value(stage).map_err(|_|rusqlite::Error::InvalidQuery)?,
            revision:r.get(2)?,status:r.get(3)?,stop:r.get(4)?,feedback:r.get(5)?,attempt:r.get(6)?,reason:r.get(7)?,revising:r.get(8)?})
    })?.collect()
}

impl SqliteStore {
    pub fn child_workers(&self, chat: i64) -> Result<std::collections::HashMap<i64, String>> {
        self.db().prepare("SELECT a.chat_id,json_extract(s.detail,'$.agent')
            FROM runs r JOIN node_attempts a ON r.id=a.run_id JOIN run_steps s ON a.step_id=s.id
            WHERE r.conversation_id=? AND a.chat_id IS NOT NULL AND json_type(s.detail,'$.agent')='text'")?
            .query_map([chat], |row| Ok((row.get(0)?,row.get(1)?)))?.collect()
    }

    /// Match a card to its original user message, including repeated prompts and paged history.
    pub fn conversation_graphs(
        &self,
        chat: i64,
        first: i64,
        end: i64,
    ) -> Result<std::collections::HashMap<i64, Value>> {
        let db = self.db();
        let mut q=db.prepare("SELECT r.message_position,r.id,count(*),sum(json_type(n.stage,'$.temporary')='object'),
            EXISTS(SELECT 1 FROM file_changes f WHERE f.run_id=r.id)
            FROM runs r JOIN task_nodes n ON n.run_id=r.id WHERE r.conversation_id=? AND r.message_position>=? AND r.message_position<?
            GROUP BY r.id")?;
        q.query_map(params![chat,first,end],|r| {
            let total=r.get::<_,i64>(2)?;
            Ok((r.get(0)?,json!({"id":r.get::<_,i64>(1)?,"total":total,"done":total,"temporary":r.get::<_,Option<i64>>(3)?.unwrap_or(0),"status":"succeeded","changes":r.get::<_,bool>(4)?})))
        })?.collect()
    }

    /// Only compact counts cross the progress channel. Answers are fetched on expansion.
    pub fn graph_progress(&self, chat: i64, run: Option<i64>) -> Result<Option<Value>> {
        let db = self.db();
        db.query_row("SELECT r.id,r.status,count(*),sum(n.status='completed'),sum(json_type(n.stage,'$.temporary')='object'),
            max(n.question IS NOT NULL), r.input,r.error,
            EXISTS(SELECT 1 FROM run_steps s WHERE s.run_id=r.id AND s.status='unknown'),
            r.pause_requested,
            max(n.review_draft IS NOT NULL),
            max(n.status='running' AND n.attempt>1 AND json_extract(n.stage,'$.read_only')=1)
            FROM runs r JOIN task_nodes n ON n.run_id=r.id
            WHERE r.conversation_id=?1 AND r.id=coalesce(?2,(SELECT max(id) FROM runs WHERE conversation_id=?1))
            AND (?2 IS NOT NULL OR (NOT r.detached AND r.status IN ('paused','interrupted','failed','cancelled'))) GROUP BY r.id",params![chat,run],|r| {
                let mut summary=json!({"id":r.get::<_,i64>(0)?,"status":r.get::<_,String>(1)?,"total":r.get::<_,i64>(2)?,
                    "done":r.get::<_,i64>(3)?,"temporary":r.get::<_,Option<i64>>(4)?.unwrap_or(0),"question":r.get::<_,bool>(5)?,
                    "unknown":r.get::<_,bool>(8)?,"pausing":r.get::<_,bool>(9)?,
                    "revising":r.get::<_,bool>(10)?,"reviewing_again":r.get::<_,bool>(11)?});
                if run.is_none() {
                    summary["message"]=json!(r.get::<_,String>(6)?);
                    summary["error"]=json!(r.get::<_,Option<String>>(7)?);
                }
                Ok(summary)
            }).optional()
    }

    pub fn turn_runs(
        &self,
        chat: i64,
        start: i64,
        end: i64,
    ) -> Result<std::collections::HashMap<i64, i64>> {
        self.db().prepare("SELECT message_position,id FROM runs WHERE conversation_id=? AND message_position>=? AND message_position<? AND detached=0")?
            .query_map(params![chat,start,end],|row|Ok((row.get(0)?,row.get(1)?)))?.collect()
    }

    /// 仅管理端查看简短的操作摘要。完整参数和输出留在执行追踪中。
    pub fn timeline(&self, chat: i64, run: i64) -> Result<Value> {
        let mut steps = self
            .db()
            .prepare(
                "SELECT s.name,s.status,s.agent_id,substr(CASE WHEN json_valid(s.detail) THEN
             coalesce(json_extract(s.detail,'$.path'),json_extract(s.detail,'$.command'),
             json_extract(s.detail,'$.stage'),json_extract(s.detail,'$.name'))
             WHEN s.name='delegate_task' THEN s.detail END,1,160),s.call_id,s.id,
             CASE WHEN s.status='failed' AND json_valid(s.result)
                THEN substr(json_extract(s.result,'$.error'),1,500) END
             FROM run_steps s JOIN runs r ON r.id=s.run_id
             WHERE r.conversation_id=? AND r.id=? AND r.detached=0 AND s.kind='tool'
             ORDER BY s.id DESC LIMIT 100",
            )?
            .query_map(params![chat, run], |r| {
                Ok(
                    json!({"name":r.get::<_,String>(0)?,"status":r.get::<_,String>(1)?,
                     "agent_id":r.get::<_,Option<i64>>(2)?,"label":r.get::<_,Option<String>>(3)?,
                     "call":r.get::<_,Option<String>>(4)?,"id":r.get::<_,i64>(5)?,"error":r.get::<_,Option<String>>(6)?}),
                )
            })?
            .collect::<Result<Vec<_>>>()?;
        steps.reverse();
        Ok(Value::Array(steps))
    }

    pub fn add_progress(&self, chat: i64, mut progress: Value, managed: bool) -> Result<Value> {
        if let Some(turn) = progress["turns"].get_mut(0)
            && let Some(run) = turn["id"].as_i64()
        {
            if let Some(mut summary) = self.graph_progress(chat, Some(run))? {
                if !managed {
                    Self::counts_only(&mut summary);
                }
                turn["collaboration"] = summary;
            }
            if managed && turn["status"] == "running" {
                let members = self.assistance(run)?;
                if !members.is_empty() {
                    turn["assistance"] = json!(members);
                }
                turn["timeline"] = self.timeline(chat, run)?;
                turn["review"] = self.turn_review(run)?;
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
        }
        Ok(progress)
    }

    pub fn counts_only(summary: &mut Value) {
        if let Some(fields) = summary.as_object_mut() {
            fields.retain(|name, _| matches!(name.as_str(), "id" | "total" | "done" | "status"));
        }
    }

    pub fn nodes(&self, run: i64) -> Result<Vec<Node>> {
        read(&self.db(), run)
    }

    pub fn start_graph(&self, run: i64, plan: &[Stage]) -> Result<()> {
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

    pub fn node_result(&self, run: i64, n: usize, base: &str) -> Result<Option<Value>> {
        self.db().query_row("SELECT result FROM task_nodes WHERE run_id=? AND ordinal=? AND fingerprint=? AND status='completed' AND result IS NOT NULL",params![run,n as i64,base],|r|r.get(0)).optional()
    }

    pub fn start_node(&self, run: i64, node: &Node, step: i64, base: &str) -> Result<bool> {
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

    pub fn finish_node(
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
        tx.execute("UPDATE task_nodes SET question=NULL,status=?,reason=?,result=?,
            review_draft=CASE WHEN ?1!='completed' THEN review_draft END,revision=revision+1 WHERE run_id=? AND ordinal=?",
            params![status,reason,child,run,number])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn ask_node(&self, run: i64, n: usize, q: &str) -> Result<String> {
        self.db().query_row("UPDATE task_nodes SET question=?,revision=revision+1 WHERE run_id=? AND ordinal=? AND status='running' RETURNING feedback",params![q,run,n as i64],|r|r.get(0))
    }

    pub fn node_signal(&self, run: i64, n: usize) -> Result<(bool, String)> {
        self.db().query_row(
            "SELECT stop,feedback FROM task_nodes WHERE run_id=? AND ordinal=?",
            params![run, n as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    }

    pub fn graph_view(&self, chat: i64, run: i64) -> Result<Value> {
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
            let history=db.prepare("SELECT id,attempt,status,reason,started,finished,chat_id,answer,
                (SELECT json_group_array(json_object('name',s.name,'status',s.status,'kind',s.kind,
                   'report',CASE WHEN s.kind='check' THEN s.result END) ORDER BY s.id)
                 FROM run_steps s WHERE s.worker_step=node_attempts.step_id)
                FROM node_attempts WHERE run_id=? AND ordinal=? ORDER BY id")?.query_map(params![run,n.number as i64],|r|Ok(json!({
                "id":r.get::<_,i64>(0)?,"attempt":r.get::<_,i64>(1)?,"status":r.get::<_,String>(2)?,
                "reason":r.get::<_,Option<String>>(3)?,"started":r.get::<_,String>(4)?,"finished":r.get::<_,Option<String>>(5)?,
                "conversation_id":r.get::<_,Option<i64>>(6)?,"answer":r.get::<_,Option<String>>(7)?,"steps":r.get::<_,Value>(8)?
            })))?.collect::<Result<Vec<_>>>()?;
            let question: Option<String> = db.query_row(
                "SELECT question FROM task_nodes WHERE run_id=? AND ordinal=?",
                params![run, n.number as i64],
                |r| r.get(0),
            )?;
            let (profile,promoted):(Option<Value>,Option<i64>)=db.query_row(
                "SELECT s.detail,p.agent_id FROM task_nodes n LEFT JOIN run_steps s ON s.id=n.step_id
                LEFT JOIN promoted_roles p ON p.run_id=n.run_id AND p.ordinal=n.ordinal WHERE n.run_id=? AND n.ordinal=?",
                params![run,n.number as i64],|r| Ok((r.get(0)?,r.get(1)?)))?;
            let profile = profile.unwrap_or_default();
            nodes.push(json!({"name":profile["agent"],"model":profile["model"],"skills":profile["skills"],"promoted_id":promoted,
                "question":question,"id":n.number,"stage":n.stage,"revision":n.revision,"status":n.status,"attempt":n.attempt,"reason":n.reason,
                "dependencies":edges.iter().map(|i|i+1).collect::<Vec<_>>(),
                "waiting_for":edges.iter().filter(|i|list[**i].status!="completed").map(|i|i+1).collect::<Vec<_>>(),
                "feedback":n.feedback,"history":history}));
        }
        let lead: i64 =
            db.query_row("SELECT agent_id FROM runs WHERE id=?", [run], |r| r.get(0))?;
        Ok(json!({"run_id":run,"agent_id":lead,"status":status,"nodes":nodes}))
    }

    pub fn run_agent(&self, chat: i64, run: i64) -> Result<Option<i64>> {
        self.db()
            .query_row(
                "SELECT agent_id FROM runs WHERE id=? AND conversation_id=?",
                params![run, chat],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn graph_action(&self, chat: i64, run: i64, input: GraphAction) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let open:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=? AND conversation_id=? AND status='running')",
            params![run,chat], |row| row.get(0))?;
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
        let number = input.id as i64;
        let feedback = input.feedback.trim();
        let changed = match input.action.as_str() {
            "append" | "edit" => {
                let Some(stage) = input.validated_stage(&list) else {return Ok(false)};
                tx.execute(
                    "INSERT INTO task_nodes(run_id,ordinal,stage) VALUES(?,?,?)
                     ON CONFLICT(run_id,ordinal) DO UPDATE SET stage=excluded.stage,review_draft=NULL,revision=revision+1",
                    params![run,number,json!(stage)],
                )?
            }
            "stop" => tx.execute(
                "UPDATE task_nodes SET stop=1,revision=revision+1
                 WHERE run_id=? AND ordinal=? AND revision=? AND status IN ('running','waiting')",
                params![run,number,input.revision],
            )?,
            "feedback" if !feedback.is_empty() && feedback.len() <= 4096 => tx.execute(
                "UPDATE task_nodes SET question=NULL,feedback=feedback||char(10)||?,revision=revision+1
                 WHERE run_id=? AND ordinal=? AND revision=? AND status IN ('running','waiting') AND length(feedback)<16000",
                params![feedback,run,number,input.revision],
            )?,
            _=>0,
        };
        tx.commit()?;
        Ok(changed == 1)
    }
}
