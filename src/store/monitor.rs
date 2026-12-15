//! 全局观察只读投影。命令参数、任务指令、错误原文和审批操作都留在所属会话。
use super::SqliteStore;
use rusqlite::{Result, params};
use serde_json::{Value, json};

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MonitorSection {
    #[default]
    Active,
    Attention,
    Failed,
    Recent,
    Schedules,
}

const PAGE: usize = 40;

// 仅对仍在执行的记录查询等待项，历史中断任务可能还留有过期问题。
const LIVE: &str = "WITH live AS (
    SELECT r.id,r.status,
      EXISTS(SELECT 1 FROM run_steps s WHERE s.run_id=r.id AND s.status='awaiting_approval') AS pending,
      EXISTS(SELECT 1 FROM task_nodes n WHERE n.run_id=r.id AND n.question IS NOT NULL) AS question
    FROM runs r WHERE r.status IN ('queued','running','stopping')
)";
const SCHEDULES: &str = "SELECT j.*,r.status AS last_status FROM schedules j
    LEFT JOIN runs r ON r.id=j.last_run
    WHERE j.due>0 OR j.error IS NOT NULL OR r.status IN ('queued','running','stopping','paused')";

impl SqliteStore {
    pub(crate) fn monitor(&self, section: MonitorSection, before: Option<i64>) -> Result<Value> {
        let db = self.db();
        let mut result = db.query_row(&format!("{LIVE}
            SELECT count(*) FILTER (WHERE status<>'queued'),count(*) FILTER (WHERE status='queued'),
              count(*) FILTER (WHERE pending OR question)+(SELECT count(*) FROM runs WHERE status='paused'),
              (SELECT count(*) FROM runs WHERE status IN ('failed','interrupted')),
              (SELECT count(*) FROM ({SCHEDULES})) FROM live"), [], |row| Ok(json!({
                "running":row.get::<_,i64>(0)?, "queued":row.get::<_,i64>(1)?,
                "attention":row.get::<_,i64>(2)?, "failed":row.get::<_,i64>(3)?,
                "schedules":row.get::<_,i64>(4)?
            })))?;
        result["month"] = db.query_row("SELECT count(*),coalesce(sum(json_extract(meter,'$.tokens')),0),
            coalesce(max(json_extract(meter,'$.estimated')),0)
            FROM model_usage WHERE month=strftime('%Y-%m','now')",[], |row| Ok(json!({
                "calls":row.get::<_,i64>(0)?, "tokens":row.get::<_,i64>(1)?, "estimated":row.get::<_,bool>(2)?
            })))?;

        // 先按状态和游标选出一页，再关联会话、成员与计量，避免未处理任务被新历史挤掉。
        let page = match section {
            MonitorSection::Schedules => format!("SELECT j.id,j.chat,json_extract(j.spec,'$.agent_id') AS agent,
                CASE WHEN j.error IS NOT NULL THEN 'error' WHEN j.last_status IN ('queued','running','stopping','paused')
                  THEN j.last_status ELSE 'scheduled' END AS status,
                0 AS pending,0 AS question,j.due,json_extract(j.spec,'$.repeat') AS interval,
                coalesce(json_extract(j.spec,'$.watch'),'')<>'' AS watch,j.last_run AS run_id
                FROM ({SCHEDULES}) j WHERE (?1 IS NULL OR j.id<?1)"),
            _ => {
                let filter = match section {
                    MonitorSection::Active => "r.status IN ('queued','running','stopping')",
                    MonitorSection::Attention => "r.status IN ('queued','running','stopping','paused') AND (r.status='paused' OR l.pending OR l.question)",
                    MonitorSection::Failed => "r.status IN ('failed','interrupted')",
                    MonitorSection::Recent => "1",
                    MonitorSection::Schedules => unreachable!(),
                };
                format!("SELECT r.id,r.conversation_id AS chat,r.agent_id AS agent,r.status,
                    coalesce(l.pending,0) AS pending,coalesce(l.question,0) AS question,
                    NULL AS due,NULL AS interval,0 AS watch,r.id AS run_id
                    FROM runs r LEFT JOIN live l ON l.id=r.id
                    WHERE ({filter}) AND (?1 IS NULL OR r.id<?1)")
            }
        };
        let query = format!("{LIVE}, page AS MATERIALIZED ({page} ORDER BY 1 DESC LIMIT ?2),
            usage AS (SELECT s.run_id,count(*) AS calls,sum(json_extract(u.meter,'$.tokens')) AS tokens,
                max(json_extract(u.meter,'$.estimated')) AS estimated
                FROM run_steps s JOIN model_usage u ON u.step_id=s.id
                WHERE s.run_id IN (SELECT run_id FROM page) GROUP BY s.run_id)
            SELECT t.id,t.status,c.id,coalesce(c.title,'会话 #'||c.id),c.default_agent_id,c.project_id,p.name,
              coalesce(a.name,'助手 #'||t.agent),t.pending,t.question,t.due,t.interval,t.watch,
              coalesce(u.calls,0),coalesce(u.tokens,0),coalesce(u.estimated,0),
              (SELECT json_group_array(coalesce(json_extract(n.stage,'$.temporary.role'),m.name,'助手 #'||n.ordinal))
                FROM task_nodes n LEFT JOIN agents m ON m.id=json_extract(n.stage,'$.agent_id')
                WHERE n.run_id=t.run_id AND n.status='running'),unixepoch(r.created_at)
            FROM page t JOIN conversations c ON c.id=t.chat
            LEFT JOIN projects p ON p.id=c.project_id LEFT JOIN agents a ON a.id=t.agent
            LEFT JOIN usage u ON u.run_id=t.run_id LEFT JOIN runs r ON r.id=t.run_id ORDER BY t.id DESC");
        let mut rows = db.prepare(&query)?.query_map(params![before,PAGE as i64+1],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?, "status":r.get::<_,String>(1)?,
            "chat":{"id":r.get::<_,i64>(2)?,"title":r.get::<_,String>(3)?,
                    "default_agent_id":r.get::<_,i64>(4)?,"project_id":r.get::<_,Option<i64>>(5)?},
            "project":r.get::<_,Option<String>>(6)?,"agent":r.get::<_,String>(7)?,
            "pending":r.get::<_,bool>(8)?,"question":r.get::<_,bool>(9)?,
            "due":r.get::<_,Option<i64>>(10)?,"interval":r.get::<_,Option<i64>>(11)?,"watch":r.get::<_,bool>(12)?,
            "calls":r.get::<_,i64>(13)?,"tokens":r.get::<_,i64>(14)?,"estimated":r.get::<_,bool>(15)?,
            "workers":r.get::<_,Value>(16)?,"created":r.get::<_,Option<i64>>(17)?
        })))?.collect::<Result<Vec<_>>>()?;
        result["more"] = json!(rows.len() > PAGE);
        rows.truncate(PAGE);
        result["rows"] = Value::Array(rows);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{MonitorSection::*, *};
    use std::path::Path;

    #[test]
    fn filters_before_paging_and_counts_only_current_waits() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let project = store.create_project("alpha", None)?;
        let a = store.create(1, Some(project.id))?.id;
        let b = store.create(1, None)?.id;
        let add = |chat: i64, state: &str| {
            store.db().query_row(
                "INSERT INTO runs(conversation_id,agent_id,input,status)
                VALUES (?,1,'sensitive-job-body',?) RETURNING id",
                params![chat, state],
                |r| r.get::<_, i64>(0),
            )
        };
        let old = add(a, "failed")?;
        let running = add(a, "running")?;
        add(b, "paused")?;
        {
            let db = store.db();
            for id in [old, running] {
                db.execute("INSERT INTO task_nodes(run_id,ordinal,stage,status,question) VALUES (?,1,?,?,?)",
                    params![id,json!({"temporary":{"role":"editor"}}),if id==old {"failed"} else {"running"},"sensitive-question"])?;
            }
            db.execute(
                "INSERT INTO task_nodes(run_id,ordinal,stage,status) VALUES (?,2,?,'running')",
                params![running, json!({"agent_id":1})],
            )?;
            db.execute(
                "INSERT INTO run_steps(run_id,agent_id,kind,name,status)
                VALUES (?,1,'tool','run_command','awaiting_approval')",
                [running],
            )?;
            for (index, month) in ["strftime('%Y-%m','now')", "'2000-01'"].iter().enumerate() {
                db.execute(
                    "INSERT INTO run_steps(run_id,agent_id,kind,name,status)
                    VALUES (?,1,'model','local','completed')",
                    [running],
                )?;
                db.execute(
                    &format!(
                        "INSERT INTO model_usage(step_id,model,meter,month)
                    VALUES (last_insert_rowid(),'local',?,{month})"
                    ),
                    [json!({"tokens":23,"estimated":index==0})],
                )?;
            }
        }
        for _ in 0..(PAGE + 8) {
            add(b, "succeeded")?;
        }
        let dashboard = store.monitor(Attention, None)?;
        assert_eq!(dashboard["attention"], 2);
        assert_eq!(dashboard["failed"], 1);
        assert_eq!(
            dashboard["month"],
            json!({"calls":1,"tokens":23,"estimated":true})
        );
        assert!(!dashboard.to_string().contains("sensitive-"));
        let live = &dashboard["rows"][1];
        assert_eq!(live["id"], running);
        assert_eq!(live["project"], "alpha");
        assert_eq!(live["workers"].as_array().unwrap().len(), 2);
        assert_eq!(live["calls"], 2);
        assert_eq!(live["tokens"], 46);
        assert_eq!(live["question"], true);
        assert_eq!(live["pending"], true);
        let failures = store.monitor(Failed, None)?;
        assert_eq!(failures["rows"][0]["id"], old);
        assert_eq!(failures["rows"][0]["question"], false);
        let page = store.monitor(Recent, None)?;
        assert_eq!(page["more"], true);
        let cursor = page["rows"][PAGE - 1]["id"].as_i64().unwrap();
        let rest = store.monitor(Recent, Some(cursor))?;
        assert_eq!(rest["rows"][0]["id"], cursor - 1);
        assert_eq!(rest["rows"][10]["id"], old);
        assert_eq!(rest["more"], false);
        Ok(())
    }
}
