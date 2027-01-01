//! 管理端仅浏览本机已发布、仍获准查看的经验。修订沿用原来源与范围，不能把私有内容转成跨项目指令。
use super::{OptionalExtension, Result, SqliteStore, Value, change, json, now, params, purge};
use rusqlite::Error;

// 当前身份、全部来源的可见性、项目和任务归属在列表及修改时使用同一查询。
// 不读取其他设备的只读副本、待交付条目、原始消息、工具回执和调度规则正文。
const VISIBLE: &str = "
    SELECT k.*,r.conversation_id,c.project_id,p.name AS project_name,
           coalesce(c.title,'新对话') AS conversation_title,unixepoch(r.created_at) AS source_at,
           h.updated_at,
           CASE WHEN h.origin IN ('manual','人工导入') OR h.origin LIKE '%import%' THEN 'imported'
                ELSE coalesce(h.origin,'unknown') END AS origin,x.share
    FROM supervisor_visible_knowledge k
    JOIN runs r ON r.id=k.source_run AND r.agent_id=?1
    JOIN conversations c ON c.id=r.conversation_id AND c.default_agent_id=r.agent_id
    JOIN supervisor_knowledge_runs v ON v.id=r.id AND v.scope=k.scope
    LEFT JOIN projects p ON p.id=c.project_id
    LEFT JOIN supervisor_knowledge_history h ON h.knowledge_id=k.id AND h.version=k.version
    LEFT JOIN sync_exports x ON x.knowledge_id=k.id
    WHERE v.status IN ('succeeded','failed') AND NOT v.corrected
      AND (k.task_id IS NULL OR k.task_id=v.task_id)";

// 同一版本在同一运行中多次提供、采用各算一次。缺少版本依据的事件不推算为本版使用。
const LIBRARY: &str = "
, matches AS MATERIALIZED (
    SELECT * FROM visible
    WHERE (?2='all' OR (?2='none' AND project_id IS NULL)
           OR (?2='task' AND task_id IS NOT NULL) OR (?2='global' AND share='global')
           OR CAST(project_id AS TEXT)=?2)
      AND (?3='' OR origin=?3)
      AND (?4='' OR instr(lower(topic),lower(?4)) OR instr(lower(content),lower(?4))
           OR instr(lower(kind),lower(?4)) OR instr(lower(tags),lower(?4))
           OR instr(lower(conversation_title),lower(?4)) OR instr(lower(project_name),lower(?4))
           OR CAST(source_run AS TEXT)=?4)
), uses AS (
    SELECT k.id,
           count(DISTINCT e.run_id) FILTER (WHERE EXISTS (
               SELECT 1 FROM json_each(e.event,'$.recalled_knowledge') a
               WHERE a.type='integer' AND a.value=k.id)) AS recalled,
           count(DISTINCT e.run_id) FILTER (WHERE EXISTS (
               SELECT 1 FROM json_each(e.event,'$.applied_knowledge') a
               WHERE a.type='integer' AND a.value=k.id)) AS applied
    FROM supervisor_events e JOIN json_each(e.event,'$.knowledge_versions') m
    JOIN matches k ON k.id=CAST(m.key AS INTEGER) AND k.version=m.value
    JOIN supervisor_knowledge_runs v ON v.id=e.run_id AND v.scope=k.scope
    WHERE v.status IN ('succeeded','failed') AND (k.task_id IS NULL OR k.task_id=v.task_id)
      AND m.type='integer' AND CAST(k.id AS TEXT)=m.key
    GROUP BY k.id
)
SELECT json_object('id',k.id,'version',k.version,'kind',k.kind,'topic',k.topic,'content',k.content,
           'tags',json(k.tags),'source_run',k.source_run,'project_id',k.project_id,
           'project_name',k.project_name,'conversation_id',k.conversation_id,
           'conversation_title',k.conversation_title,'task_id',k.task_id,'origin',k.origin,
           'source_at',k.source_at,'updated_at',k.updated_at,'expires_at',k.expires_at,'share',k.share,
           'recalled',coalesce(u.recalled,0),'applied',coalesce(u.applied,0))
    FROM matches k LEFT JOIN uses u ON u.id=k.id
    ORDER BY CASE ?5 WHEN 'applied' THEN coalesce(u.applied,0) WHEN 'recalled' THEN coalesce(u.recalled,0) END DESC,
             CASE ?5 WHEN 'oldest' THEN coalesce(k.updated_at,k.source_at) END ASC,
             coalesce(k.updated_at,k.source_at) DESC,k.id DESC";

impl SqliteStore {
    pub fn experience_library(
        &self,
        agent: i64,
        project: &str,
        origin: &str,
        query: &str,
        order: &str,
        offset: usize,
    ) -> Result<Value> {
        if !(matches!(project, "all" | "none" | "task" | "global")
            || project.parse::<i64>().is_ok_and(|v| v > 0))
            || !matches!(
                origin,
                "" | "foreground" | "reflection" | "manual_edit" | "imported"
            )
            || !matches!(order, "recent" | "oldest" | "applied" | "recalled")
            || query.chars().count() > 128
            || query.contains('\0')
        {
            return Err(Error::InvalidQuery);
        }
        let db = self.db();
        purge(&db)?;
        let mut stmt = db.prepare_cached(&format!("WITH visible AS ({VISIBLE}) {LIBRARY}"))?;
        let mut rows = stmt.query(params![agent, project, origin, query.trim(), order])?;
        let mut items = Vec::new();
        let mut total = 0;
        while let Some(row) = rows.next()? {
            let item: Value = row.get(0)?;
            // 早期版本的正文也须通过现行检查，连搜索计数都不暴露已失效的条目。
            if !change::valid_item(&item) {
                continue;
            }
            if total >= offset && items.len() < 20 {
                items.push(item);
            }
            total += 1;
        }
        Ok(json!({"items":items,"total":total}))
    }

    /// 手工修订只允许修改主题和正文，保留类别、标签、关联、时效和任务边界。
    /// 不提供 share，按既有同步语义撤回旧版。删除走原有 forget，连历史正文一起清除。
    pub fn manage_experience(
        &self,
        agent: i64,
        id: i64,
        source: i64,
        version: i64,
        edit: Option<(&str, &str)>,
    ) -> Result<bool> {
        if agent <= 0 || id <= 0 || source <= 0 || version <= 0 {
            return Err(Error::InvalidQuery);
        }
        let request = match edit {
            Some((topic, content)) => {
                json!([{"op":"update","id":id,"version":version,"topic":topic,"content":content}])
            }
            None => json!([{"op":"forget","id":id,"version":version}]),
        };
        let change = change::parse(&request)?.pop().ok_or(Error::InvalidQuery)?;
        let mut db = self.db();
        purge(&db)?;
        let tx = db.transaction()?;
        let sql = format!(
            "SELECT k.scope,t.task_id,json_object('kind',k.kind,'topic',k.topic,
                       'content',k.content,'tags',json(k.tags))
             FROM ({VISIBLE}) k JOIN task_rounds t ON t.run_id=k.source_run
             WHERE k.id=?2 AND k.source_run=?3 AND k.version=?4"
        );
        let Some((scope, task, before)) = tx
            .query_row(&sql, params![agent, id, source, version], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Value>(2)?,
                ))
            })
            .optional()?
        else {
            return Ok(false);
        };
        if !change::valid_item(&before) {
            return Ok(false);
        }
        let target = change::Target {
            run: source,
            task,
            scope: &scope,
            at: now(&tx)?,
            origin: "manual_edit",
        };
        change.apply(&tx, &target, None)?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
