//! 运行中讨论的执行者独立编号，与主执行的指令序号、版本和取消状态分开。
//! 先在本地库占用编号，再允许启动。恢复仅查看结果或中断标记，绝不重放已开始的调用。
use super::{SqliteStore, active};
use rusqlite::{Connection, Error, OptionalExtension, Result, params};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(in crate::sqlite) fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS discussion_identity ON run_discussions(run_id,id);
         CREATE TABLE IF NOT EXISTS discussion_agents(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id INTEGER NOT NULL,
            discussion_id INTEGER NOT NULL,
            scope TEXT NOT NULL,
            spec TEXT NOT NULL CHECK(json_type(spec)='object' AND octet_length(spec)<=32768),
            status TEXT NOT NULL CHECK(status IN ('running','paused','completed','partial','blocked','failed','stopped','interrupted')),
            detail TEXT NOT NULL DEFAULT '{}' CHECK(json_type(detail)='object' AND octet_length(detail)<=65536),
            created_ms INTEGER NOT NULL DEFAULT (unixepoch('subsec')*1000),
            updated_ms INTEGER NOT NULL DEFAULT (unixepoch('subsec')*1000),
            FOREIGN KEY(run_id,discussion_id) REFERENCES run_discussions(run_id,id) ON DELETE CASCADE
         ) STRICT;
         CREATE INDEX IF NOT EXISTS discussion_agent_order ON discussion_agents(run_id,discussion_id,id);
         CREATE TRIGGER IF NOT EXISTS discussion_agent_interrupted AFTER UPDATE OF status,detached ON runs
         WHEN NEW.status!='running' OR NEW.detached BEGIN
            UPDATE discussion_agents SET status='interrupted',updated_ms=unixepoch('subsec')*1000
             WHERE run_id=NEW.id AND status IN ('running','paused');
         END;
         CREATE TRIGGER IF NOT EXISTS discussion_agent_superseded AFTER UPDATE OF superseded ON run_discussions
         WHEN NEW.superseded BEGIN
            UPDATE discussion_agents SET status='interrupted',updated_ms=unixepoch('subsec')*1000
             WHERE run_id=NEW.run_id AND discussion_id=NEW.id AND status IN ('running','paused');
         END;",
    )
}

/// SQLite 不能直接扩展 CHECK。升级事务中保留旧状态、私有报告和已删除记录占用过的编号。
pub(in crate::sqlite) fn upgrade_statuses(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DROP TRIGGER IF EXISTS discussion_agent_interrupted;
         DROP TRIGGER IF EXISTS discussion_agent_superseded;
         DROP INDEX IF EXISTS discussion_agent_order;
         ALTER TABLE discussion_agents RENAME TO discussion_agents_v16;",
    )?;
    install(db)?;
    db.execute_batch(
        "INSERT INTO discussion_agents(id,run_id,discussion_id,scope,spec,status,detail,created_ms,updated_ms)
         SELECT id,run_id,discussion_id,scope,spec,status,detail,created_ms,updated_ms FROM discussion_agents_v16;
         UPDATE sqlite_sequence SET seq=max(seq,coalesce(
             (SELECT seq FROM sqlite_sequence WHERE name='discussion_agents_v16'),0))
             WHERE name='discussion_agents';
         DROP TABLE discussion_agents_v16;",
    )
}

/// 只读取执行端明确提供的公开字段，不从旧记录的私有 report 或过程材料推断摘要。
fn public_excerpt(raw: &str, limit: usize) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || SqliteStore::sensitive_report(text) {
        return None;
    }
    let mut excerpt: String = text.chars().take(limit).collect();
    if excerpt.len() < text.len() {
        excerpt.pop();
        excerpt.push('…');
    }
    Some(excerpt)
}

// 公开进度只投影分派说明、状态和终态摘要。结构化清单、证据、工具参数和输出保留在私有记录中。
pub(super) fn attach(db: &Connection, run: i64, rows: &mut [Value]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut query = db.prepare_cached(
        "SELECT a.id,a.discussion_id,a.status,json_extract(a.spec,'$.message'),
            json_extract(a.spec,'$.reason'),json_extract(a.spec,'$.progress'),
            json_extract(a.spec,'$.workspace_kind'),json_type(a.spec,'$.workspace_id') IS NOT NULL,
            json_extract(a.detail,'$.freshness'),json_extract(a.detail,'$.staged'),
            CASE WHEN json_type(a.detail,'$.public_summary')='text' THEN json_extract(a.detail,'$.public_summary') END,
            CASE WHEN json_type(a.detail,'$.public_blocker')='text' THEN json_extract(a.detail,'$.public_blocker') END
         FROM discussion_agents a JOIN task_rounds t ON t.run_id=a.run_id AND a.scope=t.scope
         WHERE a.run_id=? ORDER BY a.id",
    )?;
    let mut by_question = HashMap::<i64, Vec<Value>>::new();
    let mut records = query.query([run])?;
    while let Some(record) = records.next()? {
        let mut agent = json!({"id":record.get::<_,i64>(0)?,"status":record.get::<_,String>(2)?,
            "message":record.get::<_,String>(3)?,"reason":record.get::<_,Option<String>>(4)?.unwrap_or_default()});
        if let Some(progress) = record.get::<_, Option<String>>(5)? {
            agent["progress"] = json!(progress);
        }
        if let Some(kind) = record.get::<_, Option<String>>(6)?
            && matches!(
                kind.as_str(),
                "shared" | "project" | "isolated" | "snapshot" | "worktree"
            )
        {
            agent["workspace_kind"] = json!(kind);
            agent["workspace_explicit"] = json!(record.get::<_, bool>(7)?);
        }
        if let Some(freshness) = record.get::<_, Option<String>>(8)?
            && matches!(freshness.as_str(), "changed" | "current" | "snapshot")
        {
            agent["freshness"] = json!(freshness);
        }
        if let Some(staged) = record.get::<_, Option<bool>>(9)? {
            agent["staged"] = json!(staged);
        }
        if matches!(
            agent["status"].as_str(),
            Some("completed" | "partial" | "blocked" | "failed" | "stopped" | "interrupted")
        ) {
            for (index, field, limit) in [(10, "public_summary", 500), (11, "public_blocker", 240)]
            {
                if let Some(text) = record.get::<_, Option<String>>(index)?
                    && let Some(excerpt) = public_excerpt(&text, limit)
                {
                    agent[field] = json!(excerpt);
                }
            }
        }
        by_question
            .entry(record.get::<_, i64>(1)?)
            .or_default()
            .push(agent);
    }
    for row in rows {
        if let Some(id) = row["id"].as_i64()
            && let Some(agents) = by_question.remove(&id)
        {
            row["agents"] = Value::Array(agents);
        }
    }
    Ok(())
}

impl SqliteStore {
    /// 0 表示仍有更早的普通问题、已过期、暂停或容量不足。包含暂停中的执行者，以免绕开并发上限。
    pub fn start_discussion_agent(&self, run: i64, discussion: i64, spec: &Value) -> Result<i64> {
        if spec["message"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty() || s.len() > 8192)
            || (!spec["reason"].is_null() && spec["reason"].as_str().is_none_or(|s| s.len() > 2048))
            || (!spec["progress"].is_null()
                && spec["progress"].as_str().is_none_or(|s| s.len() > 1024))
            || spec.to_string().len() > 32768
        {
            return Err(Error::InvalidQuery);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        if !active(&tx, run)? || !super::eligible(&tx, run, discussion, false)? {
            return Ok(0);
        }
        let id = tx
            .query_row(
                "INSERT INTO discussion_agents(run_id,discussion_id,scope,spec,status)
             SELECT ?1,?2,t.scope,?3,'running' FROM task_rounds t WHERE t.run_id=?1
                AND (SELECT count(*)<32 AND count(*) FILTER(WHERE status IN ('running','paused'))<8
                     FROM discussion_agents WHERE run_id=?1)
             RETURNING id",
                params![run, discussion, spec],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        tx.commit()?;
        Ok(id.unwrap_or(0))
    }

    /// 工具调用、等待模型名额以及合并隔离改动前复核，不加载执行材料。
    pub fn discussion_agent_running(&self, run: i64, id: i64) -> Result<bool> {
        let db = self.db();
        if !active(&db, run)? {
            return Ok(false);
        }
        db.prepare_cached(
            "SELECT 1 FROM discussion_agents a
             JOIN task_rounds t ON t.run_id=a.run_id AND t.scope=a.scope
             JOIN run_discussions d ON d.run_id=a.run_id AND d.id=a.discussion_id
             WHERE a.run_id=? AND a.id=? AND a.status='running' AND NOT d.superseded
               AND d.status='pending'",
        )?
        .exists(params![run, id])
    }

    /// 只有仍属于当前运行、作用域和原讨论的活跃执行者可以提交。终态不可被晚到的模型响应覆盖。
    pub fn update_discussion_agent(
        &self,
        run: i64,
        id: i64,
        status: &str,
        detail: &Value,
    ) -> Result<bool> {
        if !matches!(
            status,
            "running"
                | "paused"
                | "completed"
                | "partial"
                | "blocked"
                | "failed"
                | "stopped"
                | "interrupted"
        ) || !detail.is_object()
            || detail.to_string().len() > 65536
        {
            return Err(Error::InvalidQuery);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        if !active(&tx, run)? {
            return Ok(false);
        }
        let changed=tx.execute(
            "UPDATE discussion_agents AS a SET status=?3,detail=?4,updated_ms=unixepoch('subsec')*1000
             WHERE a.run_id=?1 AND a.id=?2 AND a.status IN ('running','paused')
               AND EXISTS (SELECT 1 FROM run_discussions d JOIN task_rounds t ON t.run_id=d.run_id
                   WHERE d.id=a.discussion_id AND d.run_id=a.run_id AND t.scope=a.scope
                   AND NOT d.superseded AND d.status='pending')",params![run,id,status,detail])?;
        tx.commit()?;
        Ok(changed == 1)
    }

    /// 仅供调度循环和允许回看执行记录的复盘使用。这里不能返回其他运行的执行者。
    pub fn discussion_agents(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let mut q = db.prepare_cached(
            "SELECT a.id,a.discussion_id,a.spec,a.status,a.detail
             FROM discussion_agents a JOIN task_rounds t ON t.run_id=a.run_id AND a.scope=t.scope
             JOIN runs r ON r.id=a.run_id WHERE a.run_id=? AND NOT r.detached ORDER BY a.id",
        )?;
        q.query_map([run],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"discussion_id":r.get::<_,i64>(1)?,"spec":r.get::<_,Value>(2)?,
            "status":r.get::<_,String>(3)?,"detail":r.get::<_,Value>(4)?
        })))?.collect()
    }

    pub fn interrupt_discussion_agents(&self, run: i64) -> Result<usize> {
        self.db().execute(
            "UPDATE discussion_agents SET status='interrupted',updated_ms=unixepoch('subsec')*1000
             WHERE run_id=? AND status IN ('running','paused')",
            [run],
        )
    }
}
