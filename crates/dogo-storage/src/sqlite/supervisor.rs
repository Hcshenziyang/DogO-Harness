//! 一次运行有一个可恢复的调度快照和多条决策记录。复盘只读取已经结束的本次运行。
mod experience;
mod experiments;
mod knowledge;
mod learning_log;
mod lessons;
mod policy;
mod proposals;
#[cfg(test)]
mod tests;
mod trace;
pub(super) use knowledge::install as install_knowledge;
pub(super) use knowledge::publish as publish_knowledge;
pub(super) use policy::{data_root, upgrade_policy};
pub use trace::ReviewPages;

use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn install(db: &Connection) -> Result<()> {
    if !db.column_exists(None, "runs", "final_position")? {
        db.execute_batch("ALTER TABLE runs ADD COLUMN final_position INTEGER")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS supervisor_states(
            run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
            state TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS supervisor_events(
            id INTEGER PRIMARY KEY,
            run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            event TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
         CREATE INDEX IF NOT EXISTS supervisor_history ON supervisor_events(run_id,id);",
    )
}

impl SqliteStore {
    /// 仅在同一主任务、会话与已核准的模型/工作区范围内，增量重放已经落库的调度事件。
    /// 不读取执行消息、命令参数、原始回执或复盘材料。回调在读锁内运行，不可重入存储。
    pub fn visit_task_events(
        &self,
        run: i64,
        after: i64,
        mut visit: impl FnMut(i64, i64, Value),
    ) -> Result<()> {
        let db = self.db();
        let mut query = db.prepare_cached(
            "SELECT e.id,p.ordinal,e.event FROM task_rounds t
             JOIN runs r ON r.id=t.run_id
             JOIN task_rounds p ON p.task_id=t.task_id AND p.ordinal<=t.ordinal
             JOIN runs prev ON prev.id=p.run_id
             JOIN supervisor_states state ON state.run_id=p.run_id
             JOIN supervisor_events e ON e.run_id=p.run_id
             WHERE t.run_id=?1 AND e.id>?2 AND NOT r.detached AND NOT prev.detached
               AND r.conversation_id=prev.conversation_id
               AND (p.run_id=t.run_id OR (t.scope IS NOT NULL AND p.scope=t.scope))
             ORDER BY p.ordinal,e.id",
        )?;
        let mut rows = query.query(params![run, after])?;
        while let Some(row) = rows.next()? {
            visit(row.get(0)?, row.get(1)?, row.get(2)?);
        }
        Ok(())
    }

    pub fn supervisor_state(&self, run: i64) -> Result<Option<Value>> {
        self.db()
            .query_row(
                "SELECT state FROM supervisor_states WHERE run_id=?",
                [run],
                |row| row.get(0),
            )
            .optional()
    }

    /// 决策历史只追加。空事件用于只更新恢复游标，不伪造一次决策。
    pub fn supervisor_record(&self, run: i64, state: &Value, event: &Value) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO supervisor_states(run_id,state) VALUES(?,?)
            ON CONFLICT(run_id) DO UPDATE SET state=excluded.state",
            params![run, state],
        )?;
        // 面向任务的最小回执独立于本机策略和执行断点，可在清除个人策略后保留验收状态。
        let receipt = json!({"version":state["policy"]["version"],"limit":state["state"]["limit"],
            "limit_reason":state["state"]["limit_reason"],
            "verification":state["state"]["verification"],"decisions":state["state"]["decisions"]});
        tx.execute("UPDATE task_rounds SET receipt=?2,supervisor_off=NULL WHERE run_id=?1 AND receipt IS NOT ?2",params![run,receipt])?;
        if !event.is_null() {
            // 跨任务只用稳定的分组指纹，避免把其他项目的 Skill 或 MCP 名称带入复盘。
            let groups_key = event
                .get("groups")
                .or_else(|| match event["event"].as_str() {
                    Some("observation" | "guard") => state["state"].get("groups"),
                    _ => None,
                })
                .filter(|v| !v.is_null())
                .map(|groups| experience::fingerprint(groups, &event["branch_groups"]));
            tx.execute(
                "INSERT INTO supervisor_events(run_id,event)
                 VALUES(?1,json_set(?2,'$.step_cursor',coalesce(
                   (SELECT max(id) FROM run_steps WHERE run_id=?1),0),'$.groups_key',?3))",
                params![run, event, groups_key],
            )?;
        }
        tx.commit()
    }

    /// 正文只按 save_turn 同事务记录的末尾位置读取，不用「当前会话最新消息」猜测。
    /// 失败轮没有已提交的结果。控制状态、原始工具参数、审批详情和模型请求不进入复盘。
    pub fn supervisor_review(&self, run: i64) -> Result<Option<Value>> {
        let db = self.db();
        let Some((status, input, final_message)) = db
            .query_row(
                "SELECT r.status,substr(r.input,1,2048),
                    CASE WHEN r.status='succeeded' THEN m.payload END
             FROM runs r LEFT JOIN messages m
                ON m.conversation_id=r.conversation_id AND m.position=r.final_position
                AND m.agent_id=r.agent_id AND m.stopped_run IS NULL
             WHERE r.id=? AND NOT r.detached AND r.status IN ('succeeded','failed')",
                [run],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<Value>>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let supplements = db
            .prepare(
                "SELECT substr(s.message,1,512) FROM run_steering s
                 LEFT JOIN run_discussions d ON d.run_id=s.run_id AND d.ordinal=s.ordinal
                 WHERE s.run_id=? AND d.id IS NULL ORDER BY s.ordinal DESC LIMIT 6",
            )?
            .query_map([run], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        let tools = db.prepare(
            "SELECT s.id,substr(s.name,1,96),s.status,
                CASE WHEN s.name IN ('read_file','search_files','write_file','edit_file','edit_range',
                    'move_file','delete_file') AND s.status IN ('completed','failed')
                    AND typeof(s.result)='text' AND instr(s.result,char(0))=0
                THEN substr(s.result,1,512) END
            FROM run_steps s JOIN runs r ON r.id=s.run_id
            WHERE s.run_id=? AND s.kind='tool' AND s.worker_step IS NULL AND s.agent_id=r.agent_id
            ORDER BY s.id DESC LIMIT 20"
        )?
        .query_map([run], |row| {
            let result = row.get::<_, Option<String>>(3)?;
            Ok(json!({
                "step": row.get::<_, i64>(0)?,
                "name": row.get::<_, String>(1)?,
                "status": row.get::<_, String>(2)?,
                "result": result.as_deref().and_then(excerpt)
            }))
        })?
        .collect::<Result<Vec<_>>>()?;
        // 检查点不参与经验比较，只保留决策、当时的证据与预期结果。
        let events = db.prepare(
            "SELECT json_object('id',id,'event',json_extract(event,'$.event'),
                'action',json_extract(event,'$.action'),
                'applied_knowledge',json_extract(event,'$.applied_knowledge'),
                'recalled_knowledge',json_extract(event,'$.recalled_knowledge'),
                'knowledge_versions',json_extract(event,'$.knowledge_versions'),
                'knowledge_reason',substr(json_extract(event,'$.knowledge_reason'),1,400),
                'cause',json_extract(event,'$.observation.cause'),
                'batch',json_extract(event,'$.observation.batch'),
                'groups_key',json_extract(event,'$.groups_key'),
                'groups_changed',coalesce(json_extract(event,'$.groups_changed'),0),
                'groups',CASE WHEN length(json_extract(event,'$.groups'))<=1024 THEN json_extract(event,'$.groups') END,
                'branch_groups',CASE WHEN length(json_extract(event,'$.branch_groups'))<=1024 THEN json_extract(event,'$.branch_groups') END,
                'limit',json_extract(event,'$.observation.effective_mode'),
                'reason',substr(json_extract(event,'$.reason'),1,400),
                'expected',substr(json_extract(event,'$.expected'),1,400),
                'verification',json_extract(event,'$.status'),
                'evidence_batches',json_extract(event,'$.evidence_batches'),
                'progress',substr(json_extract(event,'$.report.progress'),1,320),
                'evidence',substr(json_extract(event,'$.report.evidence'),1,320))
             FROM supervisor_events WHERE run_id=? AND json_extract(event,'$.event') IS NOT 'checkpoint'
             ORDER BY id DESC LIMIT 12"
        )?
        .query_map([run], |row| row.get::<_, Value>(0))?
        .collect::<Result<Vec<_>>>()?;
        let usage: Value = db.query_row(
            "SELECT json_object('requests',count(*),'tokens',coalesce(sum(json_extract(meter,'$.tokens')),0),
                'estimated',coalesce(max(json_extract(meter,'$.estimated')),0))
             FROM model_usage m JOIN run_steps s ON m.step_id=s.id WHERE s.run_id=? AND s.name NOT IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment')",
            [run],
            |row| row.get(0),
        )?;
        let mut review = json!({
            "run_id": run,
            "knowledge_enabled": knowledge::scope(&db,run,true)?.is_some(),
            "status": status,
            "input": excerpt(&input),
            "answer": final_message.as_ref().and_then(answer),
            "supplements": supplements.iter().rev().filter_map(|s| excerpt(s)).collect::<Vec<_>>(),
            "tools": tools.into_iter().rev().collect::<Vec<_>>(),
            "events": events.into_iter().rev().collect::<Vec<_>>(),
            "similar_decisions": experience::compare(&db,run)?,
            "experience": experience::outcomes(&db,run)?,
            "obstacles": experience::obstacles(&db,run)?,
            "verification": db.query_row("SELECT json_extract(state,'$.state.verification') FROM supervisor_states WHERE run_id=?",[run],|r|r.get::<_,Option<Value>>(0)).optional()?.flatten(),
            "usage": usage
        });
        trace::scrub(&mut review);
        Ok(Some(review))
    }
}

fn excerpt(text: &str) -> Option<&str> {
    (!text.contains('\0') && !text.contains(";base64,")).then_some(text)
}

fn answer(item: &Value) -> Option<String> {
    if item["role"] != "assistant" || item.get("type").is_some_and(|t| t != "message") {
        return None;
    }
    let text = match &item["content"] {
        Value::String(s) => excerpt(s)?.chars().take(2048).collect(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p["type"] == "output_text")
            .filter_map(|p| p["text"].as_str().and_then(excerpt))
            .flat_map(str::chars)
            .take(2048)
            .collect(),
        _ => return None,
    };
    Some(text)
}
