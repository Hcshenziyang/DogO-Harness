//! 复盘只比较决策时已知条件。跨任务发给模型的只有聚合计数，不带目标、反馈原文或运行编号。
//! 一次动作后的观测窗口截至下一次调度判断，最终验收和用户纠正另计，不能据此推断因果。
use rusqlite::{Connection, Result};
use serde_json::Value;

/// 分组来自按名字排序的集合，不保留 Skill 名称、路径或目录说明。
pub(super) fn fingerprint(groups: &Value, branches: &Value) -> String {
    let assignments = serde_json::json!([
        groups,
        branches.as_array().map(Vec::as_slice).unwrap_or_default()
    ]);
    ring::digest::digest(&ring::digest::SHA256, assignments.to_string().as_bytes()).as_ref()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 拒绝授权与工具调用失败分开计数。未执行也可能是参数错误或用户临时变更，不能据此推断缺少工具。
pub(super) fn obstacles(db: &Connection, run: i64) -> Result<Value> {
    db.query_row(
        "WITH signals AS (
             SELECT count(*) FILTER(WHERE json_extract(event,'$.report.blocked')=1) AS blocked,
                    coalesce(max(json_extract(event,'$.observation.repeat')),0) AS repeated,
                    coalesce(max(json_extract(event,'$.observation.failures')),0) AS failures
             FROM supervisor_events WHERE run_id=?1
         ), tools AS (
             SELECT count(*) FILTER(WHERE status='failed') AS failed,
                    count(*) FILTER(WHERE status='not_executed') AS not_executed,
                    count(*) FILTER(WHERE status='not_executed' AND
                      (result LIKE '%拒绝调用%' OR result LIKE '%授权失效%' OR result LIKE '%权限已收紧%' OR result LIKE '%用户拒绝%')) AS denied
             FROM run_steps WHERE run_id=?1 AND kind='tool'
         )
         SELECT json_object('blocked',blocked,'repeat',repeated,'failures',failures,
                            'failed',failed,'not_executed',not_executed,'denied',denied)
         FROM signals CROSS JOIN tools", [run], |r| r.get(0))
}

// 取最近 256 条历史事件和本轮事件。被暂停、停止、删除或仍在执行的运行不进入样本。
const HISTORY: &str = "
WITH recent AS MATERIALIZED (
  SELECT id,run_id,event FROM supervisor_events
  WHERE id < (SELECT min(id) FROM supervisor_events WHERE run_id=?1)
  ORDER BY id DESC LIMIT 256
), observations AS MATERIALIZED (
  SELECT h.* FROM recent h JOIN runs r ON r.id=h.run_id JOIN task_rounds t ON t.run_id=r.id
    JOIN conversations c ON c.id=r.conversation_id
    JOIN runs active ON active.id=?1 JOIN task_rounds current ON current.run_id=active.id
    JOIN conversations here ON here.id=active.conversation_id JOIN agents a ON a.id=active.agent_id
    JOIN supervisor_states s ON s.run_id=r.id
    WHERE c.project_id IS here.project_id AND r.workspace_id IS active.workspace_id
      AND (current.scope IS NULL OR t.scope=current.scope)
      AND coalesce(json_extract(a.preferences,'$.history_mode'),'same')='same'
      AND coalesce(json_extract(s.state,'$.policy.reflection'),1)=1
      AND NOT EXISTS(SELECT 1 FROM run_steps x WHERE x.run_id=h.run_id AND x.status='unknown')
  UNION ALL
  SELECT id,run_id,event FROM supervisor_events WHERE run_id=?1
)";

// 本轮只展示最近 12 次判断。先过滤事件再截取，避免汇报和验收挤掉判断。
// 每个窗口只依赖后一个判断，保留的判断仍能查到窗口内全部工具、验收与计量记录。
const LATEST: &str = "
WITH observations AS MATERIALIZED (
  SELECT id,run_id,event FROM supervisor_events WHERE run_id=?1
  AND json_extract(event,'$.event') IN ('decision','dialogue','observation','guard')
  ORDER BY id DESC LIMIT 12
)";

// 取样边界不一定是判断窗口的终点。并发运行的下一次判断可能晚于本轮首条事件，
// 按 (run_id,id) 在同一运行内查找终点，不把这次后续判断加入历史样本。
// decision 的游标包含自己的模型调用。observation 和 guard 没有调用，游标仍属前一窗口。
const SAMPLES: &str = "
signals AS MATERIALIZED (
  SELECT e.id, e.run_id, t.task_id,t.ordinal, r.status,
    json_extract(e.event,'$.observation.cause') AS cause,
    json_extract(e.event,'$.observation.tools[#-1].tool') AS tool,
    json_extract(e.event,'$.observation.tools[#-1].status') AS outcome,
    coalesce(json_extract(e.event,'$.observation.critical'),0) AS critical,
    CASE
      WHEN json_extract(e.event,'$.observation.cause')='failures'
        THEN coalesce(json_extract(e.event,'$.observation.failures'),0)
      WHEN json_extract(e.event,'$.observation.cause') IN ('repeated_reads','stalled')
        THEN coalesce(json_extract(e.event,'$.observation.repeat'),0)
      ELSE 0 END AS depth,
    json_extract(e.event,'$.action') AS action,
    json_extract(e.event,'$.groups_key') AS groups_key,
    coalesce(json_extract(e.event,'$.groups_changed'),0) AS groups_changed,
    json_object(
      'switch',json_extract(e.event,'$.resources.model') IS NOT NULL
        AND json_extract(e.event,'$.resources.model') IS NOT json_extract(e.event,'$.observation.resources.model'),
      'effort',json_extract(e.event,'$.resources.effort'),
      'compression',json_extract(e.event,'$.resources.compression.mode')) AS adjustment,
    substr(json_extract(e.event,'$.policy'),1,12) AS version,
    json_extract(e.event,'$.step_cursor') AS cursor,
    json_extract(e.event, '$.event') IN ('decision','dialogue') AS is_decision,
    json_extract(t.receipt,'$.verification.status') AS verification
  FROM observations e JOIN runs r ON e.run_id=r.id JOIN task_rounds t ON t.run_id=e.run_id
  WHERE json_extract(e.event,'$.event') IN ('decision','dialogue','observation','guard')
    AND NOT r.detached AND r.status IN ('succeeded','failed')
    AND r.agent_id=(SELECT agent_id FROM runs WHERE id=?1)
), windows AS MATERIALIZED (
  SELECT s.*,
    json_extract(n.event,'$.step_cursor') AS until_step,
    json_extract(n.event, '$.event') IN ('decision','dialogue') AS next_is_decision,
    n.id AS until_event,
    coalesce(json_extract(n.event,'$.action') IN ('redirect','replace'),0) AS rework_after,
    row_number() OVER(PARTITION BY task_id,version,cause,tool,outcome,critical,depth ORDER BY s.id) AS sample
  FROM signals s LEFT JOIN supervisor_events n ON n.id=(
    SELECT f.id FROM supervisor_events f WHERE f.run_id=s.run_id AND f.id>s.id
      AND json_extract(f.event,'$.event') IN ('decision','dialogue','observation','guard')
    ORDER BY f.id LIMIT 1)
), results AS (
  SELECT w.*,
    (SELECT count(*) FROM run_steps x WHERE x.run_id=w.run_id AND x.id>w.cursor
      AND x.id<=coalesce(w.until_step,9223372036854775807) AND x.kind='tool'
      AND x.status IN ('failed','unknown','not_executed')) AS new_failures,
    (SELECT count(*) FROM run_steps x JOIN model_usage m ON m.step_id=x.id
      WHERE x.run_id=w.run_id AND x.kind='control' AND x.name NOT IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment')
      AND x.id BETWEEN w.cursor+1-w.is_decision AND coalesce(w.until_step-w.next_is_decision,9223372036854775807)) AS extra_calls,
    EXISTS(SELECT 1 FROM supervisor_events f WHERE f.run_id=w.run_id AND f.id>w.id
      AND f.id<=coalesce(w.until_event-1,9223372036854775807) AND json_extract(f.event,'$.event')='verification'
      AND json_extract(f.event,'$.status')='passed') AS passed_after,
    EXISTS(SELECT 1 FROM task_rounds follow JOIN run_requests q ON q.run_id=follow.run_id
      JOIN runs r2 ON r2.id=follow.run_id
      WHERE follow.task_id=w.task_id AND follow.ordinal=w.ordinal+1 AND NOT r2.detached
        AND json_extract(q.payload,'$.correction')=1) AS corrected
  FROM windows w
) ";

/// 同一主任务在相同条件、同一版本下只贡献一次样本。未介入样本单独按 observe 分组。
pub(super) fn compare(db: &Connection, run: i64) -> Result<Vec<Value>> {
    let sql=format!("{HISTORY}, {SAMPLES}
        SELECT json_object('cause',d.cause,'tool',d.tool,'outcome',d.outcome,'critical',d.critical,
            'depth',d.depth,'action',d.action,'groups_key',d.groups_key,'groups_changed',d.groups_changed,'adjustment',json(d.adjustment),'policy',d.version,'runs',count(*),
            'failed_runs',sum(d.status='failed'),'verified',sum(d.verification IS 'passed'),
            'failed_verification',sum(d.verification IS 'failed'),
            'unverified',sum(d.verification IS NULL OR d.verification='unverified'),
            'passed_after',sum(d.passed_after),'new_failures',sum(d.new_failures),
            'corrections',sum(d.corrected),'rework_after',sum(d.rework_after),'extra_calls',sum(d.extra_calls))
        FROM results d WHERE d.sample=1 AND EXISTS (
            SELECT 1 FROM signals s WHERE s.run_id=?1 AND s.task_id<>d.task_id AND d.cause=s.cause
            AND d.tool IS s.tool AND d.outcome IS s.outcome AND d.critical=s.critical AND d.depth=s.depth)
        GROUP BY d.cause,d.tool,d.outcome,d.critical,d.depth,d.action,d.groups_key,d.groups_changed,d.adjustment,d.version
        ORDER BY count(*) DESC,max(d.id) DESC LIMIT 12");
    db.prepare_cached(&sql)?
        .query_map([run], |r| r.get(0))?
        .collect()
}

/// 当前运行每次干预之后的直接结果。指令原文只在本轮有限快照中提供。
pub(super) fn outcomes(db: &Connection, run: i64) -> Result<Vec<Value>> {
    let sql=format!("{LATEST}, {SAMPLES}
        SELECT json_object('cause',cause,'action',action,'groups_key',groups_key,'groups_changed',groups_changed,'adjustment',json(adjustment),'depth',depth,'critical',critical,
          'new_failures',new_failures,'extra_calls',extra_calls,'passed_after',passed_after,'rework_after',rework_after,'corrected',corrected)
        FROM results ORDER BY id");
    db.prepare_cached(&sql)?
        .query_map([run], |r| r.get(0))?
        .collect()
}
