//! 调度者维护的私有知识。宿主限制来源、种类和版本，文本没有执行或授权语义。
mod change;
mod pending;
mod recall;

use super::{Connection, OptionalExtension, Result, SqliteStore, Value, json, params};

pub(in crate::sqlite) fn install(db: &Connection) -> Result<()> {
    let legacy = db.table_exists(None, "supervisor_knowledge")?
        && !db.column_exists(None, "supervisor_knowledge", "expires_at")?;
    // v10 的类别 CHECK 固定在表结构中。保留所有编号、来源、版本和分配过的最大编号，
    // 不能让已遗忘的编号被新记录复用。索引从正文重建，不依赖旧库是否已有索引。
    if legacy {
        db.execute_batch(
            "DROP VIEW IF EXISTS supervisor_visible_knowledge;
             DROP VIEW IF EXISTS supervisor_knowledge_runs;
             DROP TRIGGER IF EXISTS knowledge_run_deleted;
             DROP TRIGGER IF EXISTS knowledge_run_revoked;
             DROP TRIGGER IF EXISTS knowledge_erased;
             DROP TABLE IF EXISTS supervisor_knowledge_terms;
             CREATE TEMP TABLE prior_sources AS SELECT * FROM supervisor_knowledge_sources;
             DROP TABLE supervisor_knowledge_sources;
             DROP INDEX IF EXISTS knowledge_recent;
             ALTER TABLE supervisor_knowledge RENAME TO prior_knowledge;
             ALTER TABLE supervisor_knowledge_history ADD COLUMN expires_at INTEGER;
             ALTER TABLE supervisor_knowledge_history ADD COLUMN task_id INTEGER;
             ALTER TABLE supervisor_knowledge_history ADD COLUMN origin TEXT NOT NULL DEFAULT 'reflection';"
        )?;
    }
    db.execute_batch(include_str!("knowledge/install.sql"))?;
    if legacy {
        db.execute_batch(
            "INSERT INTO supervisor_knowledge(id,version,scope,kind,topic,content,tags,related,source_run)
                SELECT id,version,scope,kind,topic,content,tags,related,source_run FROM prior_knowledge;
             INSERT INTO supervisor_knowledge_sources SELECT * FROM prior_sources;
             UPDATE sqlite_sequence SET seq=max(seq,coalesce(
                (SELECT seq FROM sqlite_sequence WHERE name='prior_knowledge'),0))
                WHERE name='supervisor_knowledge';
             DROP TABLE prior_knowledge;
             DROP TABLE prior_sources;"
        )?;
    }
    let mut statement = db.prepare("SELECT id FROM supervisor_knowledge")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        recall::index(db, row.get(0)?)?;
    }
    Ok(())
}

pub(in crate::sqlite) use pending::publish;

/// 查询始终按绝对到期时间过滤。即使没有触发复盘，过期内容也随下次读写回收。
pub(super) fn purge(db: &Connection) -> Result<()> {
    if !db.prepare_cached("SELECT 1 FROM supervisor_knowledge WHERE expires_at<=unixepoch()
        UNION ALL SELECT 1 FROM supervisor_knowledge_history WHERE expires_at<=unixepoch() AND content IS NOT NULL
        UNION ALL SELECT 1 FROM supervisor_knowledge_pending WHERE expires_at<=unixepoch() LIMIT 1")?.exists([])? {
        return Ok(());
    }
    // 同一事务内先写到期回执，再按外键和知识删除触发器回收所有正文及倒排词。
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "INSERT INTO supervisor_knowledge_history(knowledge_id,version,op,kind,source_run,expires_at,task_id,origin)
            SELECT k.id,k.version+1,'expire','',k.source_run,k.expires_at,k.task_id,h.origin
            FROM supervisor_knowledge k JOIN supervisor_knowledge_history h
              ON h.knowledge_id=k.id AND h.version=k.version WHERE k.expires_at<=unixepoch();
         DELETE FROM supervisor_knowledge WHERE expires_at<=unixepoch();
         UPDATE supervisor_knowledge_history SET topic=NULL,content=NULL,tags=NULL,related=NULL,kind=''
            WHERE expires_at<=unixepoch() AND content IS NOT NULL;
         UPDATE supervisor_knowledge_publication SET status='discarded'
            WHERE run_id IN (SELECT run_id FROM supervisor_knowledge_pending WHERE expires_at<=unixepoch());
         DELETE FROM supervisor_knowledge_pending WHERE run_id IN
            (SELECT run_id FROM supervisor_knowledge_publication WHERE status='discarded');"
    )?;
    tx.commit()
}

fn task(db: &Connection, run: i64) -> Result<i64> {
    db.query_row(
        "SELECT task_id FROM task_rounds WHERE run_id=?",
        [run],
        |r| r.get(0),
    )
}

fn now(db: &Connection) -> Result<i64> {
    db.query_row("SELECT unixepoch()", [], |r| r.get(0))
}

pub(super) fn scope(db: &Connection, run: i64, write: bool) -> Result<Option<String>> {
    db.query_row(
        "SELECT scope FROM supervisor_knowledge_runs WHERE id=?1 AND
        ((status IN ('succeeded','failed') AND NOT corrected)
          OR (NOT ?2 AND status IN ('queued','running')))",
        params![run, write],
        |r| r.get(0),
    )
    .optional()
}

impl SqliteStore {
    /// 静态验证供复盘处理提前过滤；实际写入还会在同一事务内复核来源及并发版本。
    pub fn validate_supervisor_knowledge(changes: &Value) -> Result<()> {
        change::parse(changes).map(|_| ())
    }

    pub fn save_supervisor_knowledge(&self, run: i64, changes: &Value) -> Result<Vec<Value>> {
        let changes = change::parse(changes)?;
        if changes.is_empty() {
            return Ok(vec![]);
        }
        let mut db = self.db();
        purge(&db)?;
        let tx = db.transaction()?;
        let scope = scope(&tx, run, true)?.ok_or(rusqlite::Error::InvalidQuery)?;
        let target = change::Target {
            run,
            task: task(&tx, run)?,
            scope: &scope,
            at: now(&tx)?,
            origin: "reflection",
        };
        let mut result = Vec::new();
        for change in changes {
            result.push(change.apply(&tx, &target, None)?);
        }
        tx.commit()?;
        Ok(result)
    }

    pub fn supervisor_knowledge(&self, run: i64, query: &str) -> Result<Vec<Value>> {
        let mut db = self.db();
        purge(&db)?;
        let Some(scope) = scope(&db, run, false)? else {
            return Ok(vec![]);
        };
        pending::find(&mut db, run, &scope, query)
    }

    /// 仅供原任务面板显示。提议与召回走不同表，不能按知识编号读取或修改提议。
    pub fn supervisor_proposals(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let Some(scope) = scope(&db, run, true)? else {
            return Ok(vec![]);
        };
        db.prepare_cached("SELECT json_object('id',id,'kind',kind,'topic',topic,'content',content,'source_run',source_run)
            FROM supervisor_proposals WHERE source_run=?1 AND scope=?2 ORDER BY id")?
            .query_map(params![run,scope],|r|r.get(0))?.collect()
    }

    /// 按原始版本展示。遗忘、并入其他条目或来源失效后，不再返回旧正文。
    pub fn supervisor_learning_log(&self, run: i64) -> Result<Vec<Value>> {
        let db = self.db();
        purge(&db)?;
        let Some(scope) = scope(&db, run, true)? else {
            return Ok(vec![]);
        };
        db.prepare_cached(
            "SELECT json_object('id',h.knowledge_id,'version',h.version,
           'op',h.op,'kind',h.kind,'topic',coalesce(h.topic,''),'content',coalesce(h.content,''),
           'expires_at',h.expires_at,'task_only',json(CASE WHEN h.task_id IS NULL THEN 'false' ELSE 'true' END),'origin',h.origin)
           FROM supervisor_knowledge_history h
           LEFT JOIN supervisor_visible_knowledge k ON k.id=h.knowledge_id AND k.scope=?2
           WHERE h.source_run=?1 AND (h.task_id IS NULL OR h.task_id=?3)
             AND ((k.id IS NOT NULL AND (k.task_id IS NULL OR k.task_id=?3)
                 AND (h.expires_at IS NULL OR h.expires_at>unixepoch())) OR h.op IN ('forget','merged','expire'))
           ORDER BY h.knowledge_id,h.version",
        )?
        .query_map(params![run, scope, task(&db,run)?], |r| r.get(0))?
        .collect()
    }
}

#[cfg(test)]
mod tests;
