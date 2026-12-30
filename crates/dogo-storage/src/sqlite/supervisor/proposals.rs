//! 提议只供人工评估。状态仅出现在管理端和来源运行详情，不写入知识、调度事件或执行计划。
use super::{Result, SqliteStore, Value, params};
use rusqlite::Error;

// 与 knowledge::scope(..., true) 一致。三条管理路径每次均核对来源当前仍然有权展示。
const VISIBLE: &str = "
    SELECT p.id,p.kind,p.topic,p.content,p.source_run,coalesce(m.status,'pending') AS status
    FROM supervisor_proposals p
    JOIN supervisor_knowledge_runs v ON v.id=p.source_run AND v.scope=p.scope
    LEFT JOIN supervisor_proposal_reviews m ON m.proposal_id=p.id
    WHERE v.status IN ('succeeded','failed') AND NOT v.corrected";

fn valid_status(status: &str) -> bool {
    matches!(status, "pending" | "accepted" | "declined")
}

impl SqliteStore {
    pub fn supervisor_proposals(&self, run: i64) -> Result<Vec<Value>> {
        self.db()
            .prepare_cached(&format!(
                "SELECT json_object('id',id,'kind',kind,'topic',topic,'content',content,
                    'source_run',source_run,'status',status)
                 FROM ({VISIBLE}) WHERE source_run=?1 ORDER BY id"
            ))?
            .query_map([run], |row| row.get(0))?
            .collect()
    }

    /// 一条查询取得同一快照的计数和分页。状态计数只受类型、关键词和可见范围约束。
    pub fn proposal_inbox(
        &self,
        status: &str,
        kind: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value> {
        let query = query.trim();
        if (!status.is_empty() && !valid_status(status))
            || !matches!(kind, "" | "new_tool" | "builtin_tool" | "harness_core")
            || query.chars().count() > 128
            || query.contains('\0')
            || !(1..=100).contains(&limit)
        {
            return Err(Error::InvalidQuery);
        }
        let offset = i64::try_from(offset).map_err(|_| Error::InvalidQuery)?;
        let sql = format!(
            "WITH filtered AS (
                SELECT p.*, c.id AS conversation_id, coalesce(c.title,'新对话') AS conversation_title,
                       proj.name AS project_name, unixepoch(r.created_at) AS run_at
                  FROM ({VISIBLE}) p
                  JOIN runs r ON r.id=p.source_run
                  JOIN conversations c ON c.id=r.conversation_id
                  LEFT JOIN projects proj ON proj.id=c.project_id
                 WHERE (?1='' OR p.kind=?1)
                   AND (?2='' OR instr(lower(p.topic),lower(?2)) OR instr(lower(p.content),lower(?2))
                        OR instr(lower(coalesce(c.title,'新对话')),lower(?2)) OR instr(lower(proj.name),lower(?2)))
             ), page AS (
                SELECT * FROM filtered WHERE ?3='' OR status=?3 ORDER BY id DESC LIMIT ?4 OFFSET ?5
             )
             SELECT json_object(
                 'total',count(*) FILTER(WHERE ?3='' OR status=?3),
                 'counts',json_object('pending',count(*) FILTER(WHERE status='pending'),
                                      'accepted',count(*) FILTER(WHERE status='accepted'),
                                      'declined',count(*) FILTER(WHERE status='declined')),
                 'items',json((SELECT json_group_array(json_object(
                     'id',id,'kind',kind,'topic',topic,'content',content,'status',status,
                     'source_run',source_run,'conversation_id',conversation_id,
                     'conversation_title',conversation_title,'project_name',project_name,'run_at',run_at))
                     FROM page)))
             FROM filtered"
        );
        self.db()
            .prepare_cached(&sql)?
            .query_row(params![kind, query, status, limit as i64, offset], |row| {
                row.get(0)
            })
    }

    /// 只更新已发布提议的人工状态。来源失效、改口或编号不符时，单条 SQL 不会写入。
    pub fn set_proposal_status(&self, id: i64, source_run: i64, status: &str) -> Result<bool> {
        if !valid_status(status) {
            return Err(Error::InvalidQuery);
        }
        let sql = format!(
            "INSERT INTO supervisor_proposal_reviews(proposal_id,status)
             SELECT id,?3 FROM ({VISIBLE}) WHERE id=?1 AND source_run=?2
             ON CONFLICT(proposal_id) DO UPDATE SET status=excluded.status"
        );
        Ok(self
            .db()
            .prepare_cached(&sql)?
            .execute(params![id, source_run, status])?
            == 1)
    }
}
