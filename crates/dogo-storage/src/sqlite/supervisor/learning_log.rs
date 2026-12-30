//! 进入任务详情后才读取。能力提议只交给人工查看，与模型可读的调度上下文分开。
use super::{Result, SqliteStore, Value, json, params};

impl SqliteStore {
    pub fn supervisor_memory_published(&self, run: i64) -> Result<bool> {
        self.db().prepare_cached(
            "SELECT 1 FROM supervisor_knowledge_publication WHERE run_id=? AND status='published'"
        )?.exists([run])
    }

    pub fn supervisor_learning_detail(&self, chat: i64, run: i64) -> Result<Value> {
        let (decisions, sources, publication) = {
            let db = self.db();
            super::knowledge::purge(&db)?;
            db.query_row(
                "SELECT 1 FROM runs WHERE id=?1 AND conversation_id=?2 AND NOT detached",
                params![run, chat],
                |_| Ok(()),
            )?;
            let publication:String=db.query_row("SELECT coalesce((SELECT status FROM supervisor_knowledge_publication WHERE run_id=?),'none')",[run],|r|r.get(0))?;
            let Some(scope) = super::knowledge::scope(&db, run, false)? else {
                return Ok(
                    json!({"decisions":[],"sources":[],"changes":[],"proposals":[],"memory_publish":publication}),
                );
            };
            let mut query = db.prepare_cached(
                "SELECT json_object('action',json_extract(event,'$.action'),
                         'cause',json_extract(event,'$.observation.cause'),
                         'recalled',coalesce(json_extract(event,'$.recalled_knowledge'),json('[]')),
                         'applied',coalesce(json_extract(event,'$.applied_knowledge'),json('[]')),
                         'versions',coalesce(json_extract(event,'$.knowledge_versions'),json('{}')),
                         'reason',json_extract(event,'$.knowledge_reason'),
                         'memory_write_count',json_extract(event,'$.memory_write_count'),
                         'memory_write_rejected',json(CASE WHEN json_extract(event,'$.memory_write_rejected')=1 THEN 'true' ELSE 'false' END),
                         'learning',json_extract(event,'$.learning'))
                 FROM supervisor_events WHERE run_id=?1
                   AND (json_array_length(event,'$.recalled_knowledge')>0 OR json_type(event,'$.learning')='text'
                     OR json_extract(event,'$.memory_write_count')>0 OR json_extract(event,'$.memory_write_rejected')=1)
                 ORDER BY id DESC LIMIT 64",
            )?;
            let mut items = query
                .query_map([run], |row| row.get(0))?
                .collect::<Result<Vec<Value>>>()?;
            items.reverse();
            // 追溯当时实际采纳的版本。该条目已被删除、合并或来源不可见时不再显示旧正文。
            let mut sources = db.prepare_cached(
                "WITH used AS (
                    SELECT DISTINCT a.value id,json_extract(d.value,'$.versions.'||a.value) version
                    FROM json_each(?1) d JOIN json_each(d.value,'$.applied') a WHERE a.type='integer'
                 ) SELECT json_object('id',h.knowledge_id,'version',h.version,'kind',h.kind,
                            'expires_at',h.expires_at,'origin',h.origin,
                            'task_only',json(CASE WHEN h.task_id IS NULL THEN 'false' ELSE 'true' END),
                            'source_run',h.source_run,'topic',h.topic,'content',h.content)
                   FROM used u JOIN supervisor_knowledge_history h ON h.knowledge_id=u.id AND h.version=u.version
                   JOIN supervisor_visible_knowledge v ON v.id=h.knowledge_id AND v.scope=?2
                   WHERE h.content IS NOT NULL AND (h.expires_at IS NULL OR h.expires_at>unixepoch())
                     AND (v.task_id IS NULL OR v.task_id=(SELECT task_id FROM task_rounds WHERE run_id=?3))
                     AND (h.task_id IS NULL OR h.task_id=(SELECT task_id FROM task_rounds WHERE run_id=?3))
                   ORDER BY h.source_run DESC,h.knowledge_id LIMIT 24")?;
            let versions = sources
                .query_map(params![json!(items), scope, run], |row| row.get(0))?
                .collect::<Result<Vec<Value>>>()?;
            (items, versions, publication)
        };
        Ok(
            json!({"decisions":decisions, "sources":sources, "memory_publish":publication,"changes":self.supervisor_learning_log(run)?,
            "proposals":self.supervisor_proposals(run)?}),
        )
    }
}
