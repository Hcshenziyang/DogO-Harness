use super::{Connection, Result, Value, json, params};
use std::collections::BTreeSet;

const LIMIT: usize = 6;
const BUDGET: usize = 10 * 1024;

// 英文按词匹配，中文使用相邻双字，兼容不含空格的用户描述。关键字不参与构造 SQL。
pub(super) fn keywords(text: &str, limit: usize) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut word = String::new();
    let mut last = None;
    for ch in text.chars().chain([' ']) {
        if ch.is_ascii_alphanumeric() {
            word.push(ch.to_ascii_lowercase());
        } else if !word.is_empty() {
            if (2..=48).contains(&word.len()) {
                out.insert(std::mem::take(&mut word));
            } else {
                word.clear();
            }
        }
        if !ch.is_ascii() && ch.is_alphanumeric() {
            if let Some(previous) = last {
                out.insert(format!("{previous}{ch}"));
            }
            last = Some(ch);
        } else {
            last = None;
        }
        if out.len() >= limit {
            break;
        }
    }
    if text.trim().chars().count() == 1 {
        out.insert(text.trim().to_lowercase());
    }
    out
}

/// 每条知识在同一事务中更新索引。标题与标签权重较高，同一词只计一次。
pub(super) fn index(db: &Connection, id: i64) -> Result<()> {
    let (heading, body): (String, String) = db.query_row(
        "SELECT kind||' '||topic||' '||tags,content FROM supervisor_knowledge WHERE id=?",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    db.execute(
        "DELETE FROM supervisor_knowledge_terms WHERE knowledge_id=?",
        [id],
    )?;
    let mut put = db.prepare_cached(
        "INSERT OR IGNORE INTO supervisor_knowledge_terms(knowledge_id,term,weight) VALUES(?,?,?)",
    )?;
    for (text, weight) in [(heading, 3), (body, 1)] {
        for term in keywords(&text, 1024) {
            put.execute(params![id, term, weight])?;
        }
    }
    Ok(())
}

pub(super) fn outcomes(db: &Connection, scope: &str, id: i64, version: i64) -> Result<Value> {
    // 先用采用事件的部分索引选出运行；只针对这些运行按 steps_history 查工具受阻。
    // 同一运行重复引用同版知识只算一次。未做验收或证据不足都不能算验收通过。
    db.prepare_cached(
        "WITH uses AS MATERIALIZED (
            SELECT DISTINCT e.run_id FROM supervisor_events e
            WHERE json_array_length(e.event,'$.applied_knowledge')>0
              AND json_extract(e.event,'$.knowledge_versions.'||?2)=?3
              AND EXISTS(SELECT 1 FROM json_each(e.event,'$.applied_knowledge') a WHERE a.type='integer' AND a.value=?2)
         )
         SELECT json_object(
             'runs',count(*), 'failed_runs',count(*) FILTER (WHERE r.status='failed'),
             'tool_failure_runs',count(*) FILTER (WHERE EXISTS(
                 SELECT 1 FROM run_steps x WHERE x.run_id=r.id AND x.kind='tool'
                    AND x.status IN ('failed','not_executed'))),
             'verified',count(*) FILTER (WHERE r.verified),
             'verified_failed',count(*) FILTER (WHERE json_extract(t.receipt,'$.verification.status')='failed'),
             'unverified',count(*) FILTER (WHERE coalesce(json_extract(t.receipt,'$.verification.status'),'unverified')='unverified'),
             'corrections',count(*) FILTER (WHERE r.corrected))
         FROM uses u JOIN supervisor_knowledge_runs r ON r.id=u.run_id
         JOIN task_rounds t ON t.run_id=r.id
         WHERE r.scope=?1 AND r.status IN ('succeeded','failed')"
    )?.query_row(params![scope,id,version],|row|row.get(0))
}

pub(super) fn find(db: &Connection, run: i64, scope: &str, query: &str) -> Result<Vec<Value>> {
    let terms = json!(keywords(&query.chars().take(1024).collect::<String>(), 48));
    let mut statement = db.prepare_cached(
        "WITH used AS MATERIALIZED (
            SELECT DISTINCT a.value id,json_extract(e.event,'$.knowledge_versions.'||a.value) version
            FROM supervisor_events e JOIN runs r ON r.id=e.run_id
            JOIN json_each(e.event,'$.applied_knowledge') a
            WHERE e.run_id=?2 AND r.status IN ('succeeded','failed') AND a.type='integer'
        ), matches AS MATERIALIZED (
            SELECT k.id,sum(t.weight) score FROM json_each(?3) q
            CROSS JOIN supervisor_knowledge_terms t ON t.term=q.value
            JOIN supervisor_visible_knowledge k ON k.id=t.knowledge_id
            WHERE k.scope=?1 AND (k.task_id IS NULL OR k.task_id=?4) GROUP BY k.id
            ORDER BY score DESC,k.source_run DESC,k.id DESC LIMIT 32
        ), ids AS (
            SELECT id FROM (SELECT id FROM supervisor_visible_knowledge
                            WHERE scope=?1 AND (task_id IS NULL OR task_id=?4) ORDER BY source_run DESC,id DESC LIMIT 8)
            UNION SELECT id FROM used
            UNION SELECT id FROM matches)
         SELECT json_object('id',k.id,'version',k.version,'kind',k.kind,
          'topic',k.topic,'content',k.content,'tags',json(k.tags),'source_run',k.source_run,
          'expires_at',k.expires_at,'task_only',json(CASE WHEN k.task_id IS NULL THEN 'false' ELSE 'true' END),
          'related',json((SELECT json_group_array(link.id) FROM json_each(k.related) a
                 JOIN supervisor_visible_knowledge link ON link.id=a.value AND link.scope=k.scope AND (link.task_id IS NULL OR link.task_id=?4)))),
          CASE WHEN used.id IS NOT NULL THEN 'applied'
               WHEN matches.id IS NOT NULL THEN 'keyword' ELSE 'recent' END
         FROM ids JOIN supervisor_visible_knowledge k ON k.id=ids.id
         LEFT JOIN used ON used.id=k.id AND used.version=k.version
         LEFT JOIN matches ON matches.id=k.id
         WHERE k.scope=?1 AND (k.task_id IS NULL OR k.task_id=?4)
         ORDER BY used.id IS NOT NULL DESC,matches.score DESC,k.source_run DESC,k.id DESC LIMIT 32",
    )?;
    let mut selected = Vec::new();
    let mut room = BUDGET;
    let mut rows = statement.query(params![scope, run, terms, super::task(db, run)?])?;
    while let Some(row) = rows.next()? {
        let source: String = row.get(1)?;
        // 没有文本交集时只给少量近期样本，让模型判断是否适用。
        if selected.len() >= LIMIT || (source == "recent" && selected.len() >= 2) {
            break;
        }
        let mut item: Value = row.get(0)?;
        if !super::change::valid_item(&item) {
            continue;
        }
        let id = item["id"].as_i64().ok_or(rusqlite::Error::InvalidQuery)?;
        let version = item["version"]
            .as_i64()
            .ok_or(rusqlite::Error::InvalidQuery)?;
        item["outcomes"] = outcomes(db, scope, id, version)?;
        item["match"] = source.into();
        let bytes = item.to_string().len();
        if bytes <= room {
            room -= bytes;
            selected.push(item);
        }
    }
    super::sync::augment(db, run, scope, &terms, &mut selected, LIMIT, BUDGET)?;
    Ok(selected)
}
