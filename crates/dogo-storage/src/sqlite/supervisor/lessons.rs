//! 预设提示和观察统计不读取候选文件。独立的长期经验见 knowledge 模块。
use super::{Result, SqliteStore, Value, json, params};
use std::collections::HashSet;

// 持久化稳定的标签，以便将来调整文案。读写两处都用白名单，候选文件被手改也不会成为提示词来源。
const SUGGESTIONS: &[(&str, &str)] = &[
    ("review", "先独立复核"),
    ("verify", "先补充证据"),
    ("scope", "缩小分工"),
    ("clarify", "先澄清目标"),
    ("resources", "调整资源"),
    ("permission", "核实权限"),
];

/// 仅收录在本次运行中实际发生过的判断条件。自由文本（包括否定建议）不参与分类。
pub(super) fn tags(db: &rusqlite::Connection, run: i64, lessons: &Value) -> Result<Value> {
    let mut matches=db.prepare_cached(
        "SELECT 1 FROM supervisor_events WHERE run_id=?1 AND json_extract(event,'$.observation.cause')=?2
            AND json_extract(event,'$.event') IN ('dialogue','decision','observation','guard')
            AND json_type(event,'$.action')='text'")?;
    let mut tags = Vec::new();
    for item in lessons.as_array().into_iter().flatten().take(2) {
        if let (Some(cause), Some(advice)) = (item["cause"].as_str(), item["advice"].as_str())
            && item.as_object().is_some_and(|o| o.len() == 2)
            && valid_cause(cause)
            && SUGGESTIONS.iter().any(|(key, _)| advice == *key)
            && matches.exists(params![run, cause])?
            && !tags.contains(item)
        {
            tags.push(item.clone());
        }
    }
    Ok(Value::Array(tags))
}

fn valid_cause(cause: &str) -> bool {
    !cause.is_empty()
        && cause.len() <= 64
        && cause.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

fn render(tags: &Value, cause: &str) -> Vec<&'static str> {
    SUGGESTIONS
        .iter()
        .filter(|(key, _)| {
            tags.as_array().is_some_and(|list| {
                list.iter()
                    .take(2)
                    .any(|v| v["cause"] == cause && v["advice"].as_str() == Some(*key))
            })
        })
        .map(|(_, text)| *text)
        .take(2)
        .collect()
}

#[derive(Default)]
struct Sample {
    action: String,
    runs: usize,
    failed: usize,
    verified: usize,
    corrections: usize,
    suggestions: Vec<&'static str>,
}

impl SqliteStore {
    /// 没有生成 Markdown 候选也可独立保存已验证的预设建议。
    pub fn save_supervisor_lessons(&self, run: i64, version: &str, lessons: &Value) -> Result<()> {
        let db = self.db();
        let validated = tags(&db, run, lessons)?;
        if validated.as_array().is_none_or(Vec::is_empty) {
            return Ok(());
        }
        db.query_row(
            "INSERT INTO supervisor_suggestions(run_id,version,tags)
             SELECT r.id,?2,?3 FROM runs r JOIN supervisor_states s ON s.run_id=r.id
             WHERE r.id=?1 AND r.status IN ('succeeded','failed') AND NOT r.detached
               AND json_extract(s.state,'$.policy.version')=?2
               AND json_extract(s.state,'$.policy.enabled')=1 AND json_extract(s.state,'$.policy.reflection')=1
             ON CONFLICT(run_id) DO UPDATE SET version=excluded.version,tags=excluded.tags
             RETURNING run_id",params![run,version,validated], |_|Ok(()))
    }

    /// 在触发本轮判断前读取最近 30 天的可比样本。每个历史主任务只计算最近一次该情形，
    /// 限于同一项目、执行身份、模型连接和工作目录。只让最新样本的建议生效，避免旧经验覆盖新失败。
    pub fn supervisor_lessons(&self, run: i64, cause: &str) -> Result<Vec<Value>> {
        if !valid_cause(cause) {
            return Ok(Vec::new());
        }
        let db = self.db();
        let mut statement = db.prepare_cached(
            "WITH current AS (
                SELECT t.task_id,t.scope,c.project_id,r.agent_id,r.workspace_id,
                       json_extract(s.state,'$.policy.version') version
                FROM runs r JOIN task_rounds t ON t.run_id=r.id JOIN conversations c ON c.id=r.conversation_id
                JOIN agents a ON a.id=r.agent_id JOIN supervisor_states s ON s.run_id=r.id
                WHERE r.id=?1 AND r.status IN ('queued','running') AND NOT r.detached AND NOT a.deleted
                    AND length(t.scope)>0 AND coalesce(json_extract(a.preferences,'$.history_mode'),'same')='same'
                    AND json_extract(s.state,'$.policy.enabled')=1 AND json_extract(s.state,'$.policy.reflection')=1
            )
            SELECT t.task_id,json_extract(e.event,'$.action'),r.status,
                   json_extract(t.receipt,'$.verification.status') IS 'passed',
                   EXISTS(SELECT 1 FROM task_rounds follow JOIN run_requests q ON q.run_id=follow.run_id
                          JOIN runs next ON next.id=q.run_id
                          WHERE follow.task_id=t.task_id AND follow.ordinal=t.ordinal+1
                            AND NOT next.detached AND json_extract(q.payload,'$.correction')=1),
                   advice.tags
            FROM current JOIN task_rounds t ON t.scope=current.scope AND t.task_id<>current.task_id
            JOIN runs r ON r.id=t.run_id AND r.agent_id=current.agent_id AND r.workspace_id IS current.workspace_id
            JOIN conversations c ON c.id=r.conversation_id AND c.project_id IS current.project_id
            JOIN supervisor_states s ON s.run_id=r.id JOIN supervisor_events e ON e.run_id=r.id
            LEFT JOIN supervisor_suggestions advice ON advice.run_id=r.id AND advice.version=current.version
                AND advice.version=json_extract(s.state,'$.policy.version')
            WHERE r.id<?1 AND r.status IN ('succeeded','failed') AND NOT r.detached
              AND r.created_at>=datetime('now','-30 days')
              AND json_extract(s.state,'$.policy.enabled')=1 AND json_extract(s.state,'$.policy.reflection')=1
              AND json_extract(e.event,'$.event') IN ('decision','observation','guard','dialogue')
              AND json_extract(e.event,'$.observation.cause')=?2
              AND json_type(e.event,'$.action')='text'
              AND NOT EXISTS (SELECT 1 FROM run_steps x WHERE x.run_id=r.id AND
                 (x.status='unknown' OR x.name='supervisor_experiment'))
            ORDER BY e.id DESC LIMIT 256")?;
        let mut seen = HashSet::new();
        let mut samples: Vec<Sample> = Vec::new();
        let mut rows = statement.query(params![run, cause])?;
        while let Some(row) = rows.next()? {
            let action: String = row.get(1)?;
            if !matches!(
                action.as_str(),
                "reply"
                    | "execute"
                    | "adjust_resources"
                    | "accept"
                    | "ask"
                    | "continue"
                    | "redirect"
                    | "review"
                    | "parallel"
                    | "replace"
                    | "verify"
                    | "assign"
                    | "limit"
                    | "restore"
                    | "pause"
                    | "stop"
                    | "observe"
            ) || !seen.insert(row.get::<_, i64>(0)?)
            {
                continue;
            }
            let failed = row.get::<_, String>(2)? == "failed";
            let corrected = row.get::<_, bool>(4)?;
            let sample = if let Some(i) = samples.iter().position(|s| s.action == action) {
                &mut samples[i]
            } else if samples.len() < 4 {
                let suggestions = if corrected {
                    Vec::new()
                } else {
                    render(&row.get::<_, Option<Value>>(5)?.unwrap_or_default(), cause)
                };
                samples.push(Sample {
                    action,
                    suggestions,
                    ..Default::default()
                });
                samples.last_mut().unwrap()
            } else {
                continue;
            };
            sample.runs += 1;
            sample.failed += usize::from(failed);
            sample.verified += usize::from(row.get::<_, bool>(3)?);
            sample.corrections += usize::from(corrected);
        }
        Ok(samples
            .into_iter()
            .map(|s| {
                json!({"cause":cause,"action":s.action,"runs":s.runs,
            "failed_runs":s.failed,"verified":s.verified,"corrections":s.corrections,
            "suggestions":s.suggestions})
            })
            .collect())
    }
}
