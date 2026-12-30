//! 在线变更在当前运行先用保存点预演。其他任务仍读取已发布版本。
//! 最终交付时重新校验权限、用户版本和依赖，任何冲突只丢弃待提交变更。
use super::{
    Connection, OptionalExtension, Result, SqliteStore, Value, change, json, now, params, recall,
    task,
};
use rusqlite::{Error, Transaction};

fn current(db: &Connection, run: i64, scope: &str, revision: i64, status: &str) -> Result<bool> {
    db.prepare_cached(
        "SELECT 1 FROM supervisor_knowledge_runs r JOIN supervisor_states s ON s.run_id=r.id
         WHERE r.id=?1 AND r.scope=?2 AND NOT r.corrected AND r.status=?4
         AND coalesce(json_extract(s.state,'$.state.revision'),0)=?3
         AND (SELECT count(*) FROM run_steering WHERE run_id=r.id)=?3",
    )?
    .exists(params![run, scope, revision, status])
}

// 为预演的新增记录分配稳定编号。放弃的编号允许留空，不会被并发任务复用。
fn reserve(db: &Connection, table: &str) -> Result<i64> {
    db.execute("INSERT INTO sqlite_sequence(name,seq) SELECT ?1,0 WHERE NOT EXISTS(SELECT 1 FROM sqlite_sequence WHERE name=?1)",[table])?;
    db.query_row(
        "UPDATE sqlite_sequence SET seq=seq+1 WHERE name=? RETURNING seq",
        [table],
        |r| r.get(0),
    )
}

fn versions(db: &Connection, changes: &[change::Change]) -> Result<Value> {
    let mut out = json!({});
    for id in changes.iter().flat_map(|c| c.dependencies()) {
        let version: i64 = db.query_row(
            "SELECT version FROM supervisor_visible_knowledge WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        out[id.to_string()] = json!(version);
    }
    Ok(out)
}

fn replay(
    db: &Connection,
    run: i64,
    scope: &str,
    status: &str,
    select: Option<i64>,
) -> Result<(Vec<Value>, Value)> {
    let mut response = vec![];
    let mut dependencies = Value::Null;
    let task = task(db, run)?;
    let mut statement = db.prepare_cached(
        "SELECT ordinal,revision,scope,created_at,changes,ids,dependencies,
          expires_at IS NULL OR expires_at>unixepoch()
        FROM supervisor_knowledge_pending WHERE run_id=? ORDER BY ordinal",
    )?;
    let mut rows = statement.query([run])?;
    while let Some(row) = rows.next()? {
        let ordinal: i64 = row.get(0)?;
        let revision: i64 = row.get(1)?;
        let changes = change::parse(&row.get(4)?)?;
        let ids: Value = row.get(5)?;
        let saved: Value = row.get(6)?;
        if row.get::<_, String>(2)? != scope
            || !row.get::<_, bool>(7)?
            || !current(db, run, scope, revision, status)?
        {
            return Err(Error::InvalidQuery);
        }
        let expected = versions(db, &changes)?;
        if saved.is_null() && select == Some(ordinal) {
            dependencies = expected;
        } else if saved != expected {
            return Err(Error::InvalidQuery);
        }
        let target = change::Target {
            run,
            scope,
            task,
            at: row.get(3)?,
            origin: "foreground",
        };
        for (index, change) in changes.into_iter().enumerate() {
            let receipt = change.apply(db, &target, ids[index].as_i64())?;
            if select == Some(ordinal) {
                response.push(receipt);
            }
        }
    }
    Ok((response, dependencies))
}

impl SqliteStore {
    pub fn stage_supervisor_knowledge(
        &self,
        run: i64,
        revision: usize,
        changes: &Value,
    ) -> Result<Vec<Value>> {
        let revision = i64::try_from(revision).map_err(|_| Error::InvalidQuery)?;
        let batch = change::parse(changes)?;
        if batch.is_empty() {
            return Ok(Vec::new());
        }
        let mut db = self.db();
        super::purge(&db)?;
        let mut tx = db.transaction()?;
        let scope = super::scope(&tx, run, false)?.ok_or(Error::InvalidQuery)?;
        if !current(&tx, run, &scope, revision, "running")? {
            return Err(Error::InvalidQuery);
        }
        let duplicate = tx
            .query_row(
                "SELECT ordinal FROM supervisor_knowledge_pending
            WHERE run_id=? AND revision=? AND changes=?",
                params![run, revision, changes],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        let ordinal = if let Some(n) = duplicate {
            n
        } else {
            let mut ids = Vec::new();
            let at = now(&tx)?;
            let mut deadlines = Vec::new();
            for change in &batch {
                ids.push(
                    change
                        .created_table()
                        .map(|table| reserve(&tx, table))
                        .transpose()?,
                );
                deadlines.extend(change.expiry(at)?);
            }
            tx.query_row("INSERT INTO supervisor_knowledge_pending(run_id,ordinal,revision,scope,created_at,expires_at,changes,ids,dependencies)
                VALUES(?1,(SELECT coalesce(max(ordinal),0)+1 FROM supervisor_knowledge_pending WHERE run_id=?1),?2,?3,?4,?5,?6,?7,'null')
                RETURNING ordinal",params![run,revision,scope,at,deadlines.into_iter().min(),changes,json!(ids)],|row|row.get::<_,i64>(0))?
        };
        let (response, dependencies) = {
            let preview = tx.savepoint()?;
            replay(&preview, run, &scope, "running", Some(ordinal))?
        };
        if duplicate.is_none() {
            tx.execute("UPDATE supervisor_knowledge_pending SET dependencies=? WHERE run_id=? AND ordinal=?",params![dependencies,run,ordinal])?;
            tx.execute("INSERT OR REPLACE INTO supervisor_knowledge_publication(run_id,status) VALUES(?,'pending')",[run])?;
        }
        tx.commit()?;
        Ok(response)
    }
}

fn pending(db: &Connection, run: i64) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM supervisor_knowledge_pending WHERE run_id=?")?
        .exists([run])
}

fn finish(db: &Connection, run: i64, published: bool) -> Result<()> {
    db.execute(
        "DELETE FROM supervisor_knowledge_pending WHERE run_id=?",
        [run],
    )?;
    db.execute(
        "UPDATE supervisor_knowledge_publication SET status=? WHERE run_id=?",
        params![if published { "published" } else { "discarded" }, run],
    )?;
    Ok(())
}

pub(super) fn find(db: &mut Connection, run: i64, scope: &str, query: &str) -> Result<Vec<Value>> {
    if pending(db, run)? {
        {
            let preview = db.savepoint()?;
            if replay(&preview, run, scope, "running", None).is_ok() {
                return recall::find(&preview, run, scope, query);
            }
        }
        finish(db, run, false)?;
    }
    recall::find(db, run, scope, query)
}

pub(in crate::sqlite) fn publish(tx: &mut Transaction<'_>, run: i64) -> Result<()> {
    if !pending(tx, run)? {
        return Ok(());
    }
    let published = if let Some(scope) = super::scope(tx, run, true)? {
        let attempt = tx.savepoint()?;
        if replay(&attempt, run, &scope, "succeeded", None).is_ok() {
            attempt.commit()?;
            true
        } else {
            false
        }
    } else {
        false
    };
    finish(tx, run, published)
}
