//! 用户点名的协助成员绑定到原回合及补充消息序号，不作为新的聊天消息保存。
use super::SqliteStore;
use rusqlite::{Connection, Result, params};
use serde_json::Value;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS assistance_groups (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
            ordinal INTEGER, request_id TEXT, supplement TEXT, invitation TEXT NOT NULL,
            UNIQUE(run_id,ordinal), UNIQUE(run_id,request_id)
        );
        CREATE TABLE IF NOT EXISTS run_assistance (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            group_id INTEGER NOT NULL REFERENCES assistance_groups(id) ON DELETE CASCADE,
            seat INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'queued',
            name TEXT, model TEXT, answer TEXT, error TEXT,
            UNIQUE(group_id,seat)
        );",
    )
}

/// 零序号随原问题，正序号随补充指令，空序号只发给后台成员。受理与分工在同一事务内。
pub(super) fn insert(
    db: &Connection,
    run: i64,
    ordinal: Option<usize>,
    key: Option<&str>,
    supplement: Option<&str>,
    invitation: &Value,
) -> Result<()> {
    if invitation.is_null() {
        return Ok(());
    }
    let id: i64 = db.query_row(
        "INSERT INTO assistance_groups(run_id,ordinal,request_id,supplement,invitation)
         VALUES(?1,?2,?3,?4,?5) RETURNING id",
        params![run, ordinal.map(|v| v as i64), key, supplement, invitation],
        |r| r.get(0),
    )?;
    db.execute(
        "INSERT INTO run_assistance(group_id,seat) SELECT ?1,key FROM json_each(?2,'$.members')",
        params![id, invitation],
    )?;
    Ok(())
}

pub(super) fn interrupt(db: &Connection, run: i64, error: &str) -> Result<()> {
    db.execute(
        "UPDATE run_assistance SET status='interrupted',error=?2
         WHERE group_id IN (SELECT id FROM assistance_groups WHERE run_id=?1)
         AND status IN ('running','queued')",
        params![run, error],
    )?;
    Ok(())
}

#[derive(serde::Serialize)]
pub struct AssistantRecord {
    pub id: i64,
    pub ordinal: Option<i64>,
    pub supplement: Option<String>,
    pub background: bool,
    pub member: Value,
    pub status: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub answer: Option<String>,
    pub error: Option<String>,
}

impl SqliteStore {
    pub fn add_background_assistance(
        &self,
        run: i64,
        key: Option<&str>,
        message: &str,
        group: &Value,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        insert(&tx, run, None, key, Some(message), group)?;
        tx.commit()
    }

    /// 原回答已提交时，停止后台协助不得更改主回合终态和历史。
    pub fn stop_assistance(&self, run: i64, error: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        interrupt(&tx, run, error)?;
        tx.execute(
            "UPDATE run_steps SET status='interrupted',finished_ms=unixepoch('subsec')*1000
             WHERE run_id=? AND status='started'",
            [run],
        )?;
        tx.commit()
    }

    pub fn assistance(&self, run: i64) -> Result<Vec<AssistantRecord>> {
        self.db()
            .prepare(
                "SELECT a.id,g.ordinal,json_extract(g.invitation,'$.background'),
                        json_extract(g.invitation,'$.members['||a.seat||']'),a.status,a.name,a.model,a.answer,a.error,
                        coalesce(g.supplement,s.message)
                 FROM assistance_groups g JOIN run_assistance a ON a.group_id=g.id
                 LEFT JOIN run_steering s ON s.run_id=g.run_id AND s.ordinal=g.ordinal
                 WHERE g.run_id=? ORDER BY g.id,a.seat",
            )?
            .query_map([run], |r| {
                Ok(AssistantRecord {
                    id: r.get(0)?,
                    ordinal: r.get(1)?,
                    background: r.get(2)?,
                    member: r.get(3)?,
                    status: r.get(4)?,
                    name: r.get(5)?,
                    model: r.get(6)?,
                    answer: r.get(7)?,
                    error: r.get(8)?,
                    supplement: r.get(9)?,
                })
            })?
            .collect()
    }

    pub fn start_assistant(&self, run: i64, id: i64, name: &str, model: &str) -> Result<bool> {
        self.db()
            .execute(
                "UPDATE run_assistance SET status='running', name=?3, model=?4, error=NULL
             WHERE id=?2 AND group_id IN (SELECT id FROM assistance_groups WHERE run_id=?1) AND status IN ('queued','interrupted')",
                params![run, id, name, model],
            )
            .map(|n| n == 1)
    }

    pub fn finish_assistant(
        &self,
        run: i64,
        id: i64,
        result: std::result::Result<&str, &str>,
    ) -> Result<()> {
        self.db().execute(
            "UPDATE run_assistance SET status=?3, answer=?4, error=?5
             WHERE id=?2 AND group_id IN (SELECT id FROM assistance_groups WHERE run_id=?1) AND status IN ('queued','running','interrupted')",
            params![
                run,
                id,
                if result.is_ok() {
                    "succeeded"
                } else {
                    "failed"
                },
                result.ok(),
                result.err()
            ],
        )?;
        Ok(())
    }
}
