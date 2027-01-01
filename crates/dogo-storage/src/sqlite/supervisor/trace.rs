//! 私有轨迹只追加到所属运行。既不作为可恢复的模型输入，也不参与消息位置、搜索或分支复制。
use super::{Connection, Result, SqliteStore, Value, json, params};
use rusqlite::OptionalExtension;

const PAGE_BYTES: usize = 16 * 1024;

// 只投影对话文本和工具交换。协议里的推理、模型指令、二进制附件、认证头不进入轨迹。
// 正文和工具输出本身仍可能含敏感内容，复盘时不得跨执行范围读取。
fn text(item: &Value) -> Option<String> {
    match item {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let body = parts
                .iter()
                .filter(|p| {
                    matches!(
                        p["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    )
                })
                .filter_map(|p| p["text"].as_str())
                .collect::<String>();
            (!body.is_empty()).then_some(body)
        }
        _ => None,
    }
}

fn trace_message(item: &Value) -> Option<Value> {
    let mut record = match item["type"].as_str() {
        Some("function_call") => json!({
            "type":"function_call","name":item["name"].as_str()?,
            "call_id":item["call_id"].as_str(), "arguments":item["arguments"].as_str()
        }),
        Some("function_call_output") => json!({
            "type":"function_call_output","call_id":item["call_id"].as_str(),
            "output":text(&item["output"])?
        }),
        None | Some("message") if matches!(item["role"].as_str(), Some("user" | "assistant")) => {
            json!({"role":item["role"],"content":text(&item["content"])?})
        }
        _ => return None,
    };
    scrub(&mut record);
    Some(record)
}

/// 先检查整个字段再切页，避免分段边界把凭据拆开。宁可省略命中字段也不猜凭据的终点。
pub(super) fn sensitive(raw: &str) -> bool {
    sensitive_field(raw, false)
}

fn sensitive_field(raw: &str, report: bool) -> bool {
    if raw.contains('\0') {
        return true;
    }
    let lower = raw.to_ascii_lowercase();
    if lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .any(|part| part.starts_with("sk-"))
    {
        return true;
    }
    if [
        ";base64,",
        "data:image/",
        "bearer ",
        "private key-----",
        "ghp_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "encrypted_content",
        "reasoning_content",
        "\"reasoning\"",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return true;
    }
    // 配置项名可以出现在正常问题里（例如“如何配置 API_KEY”），出现赋值或认证头才判为敏感。
    if [
        "authorization",
        "cookie",
        "password",
        "passwd",
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "refresh_token",
        "token",
        "client_secret",
        "secret_key",
        "secret",
        "私钥",
        "密钥",
        "密码",
    ]
    .iter()
    .any(|key| {
        lower.match_indices(key).any(|(pos, _)| {
            let rest = lower[pos + key.len()..].trim_start_matches([' ', '\t', '"', '\'', '\\']);
            rest.starts_with(['=', ':', '：']) || rest.starts_with('是')
        })
    }) {
        return true;
    }
    // 复盘和知识写入仍按完整编码串检查。报告中有文件扩展名的路径按分量检查，
    // 以免把多个普通目录连同斜杠合计为一个长编码串。凭据标记始终先查完整字段。
    raw.split(|c: char| !(c.is_ascii_alphanumeric() || "+/=_-.".contains(c)))
        .any(|token| {
            let path = report
                && token.contains('/')
                && !token.contains(['+', '='])
                && token
                    .trim_end_matches('.')
                    .rsplit_once('.')
                    .is_some_and(|(stem, ext)| {
                        !stem.is_empty()
                            && !ext.is_empty()
                            && ext.len() <= 16
                            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                    });
            token.split(|c| c == '.' || (path && c == '/')).any(|s| {
                s.len() >= 64
                    && s.bytes().any(|b| b.is_ascii_uppercase())
                    && s.bytes().any(|b| b.is_ascii_lowercase())
            })
        })
}

pub(super) fn scrub(value: &mut Value) {
    match value {
        Value::String(s) if sensitive(s) => *s = "[已省略敏感或编码内容]".into(),
        Value::Array(a) => a.iter_mut().for_each(scrub),
        Value::Object(o) => o.values_mut().for_each(scrub),
        _ => {}
    }
}

impl SqliteStore {
    /// 执行报告及其公开摘要使用同一敏感内容检查，必须传入完整字段。
    pub fn sensitive_report(text: &str) -> bool {
        sensitive_field(text, true)
    }

    /// 每次只接收刚生成的消息，记录提交当时已存在的步骤与调度事件位置，便于还原交错执行。
    pub fn record_agent_trace(&self, run: i64, lane: &str, messages: &[Value]) -> Result<()> {
        if lane.is_empty()
            || lane.len() > 128
            || !lane
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":._/-".contains(&b))
        {
            return Err(rusqlite::Error::InvalidQuery);
        }
        let items: Vec<_> = messages.iter().filter_map(trace_message).collect();
        if items.is_empty() {
            return Ok(());
        }
        self.db().query_row(
            "INSERT INTO agent_traces(run_id,lane,step_cursor,event_cursor,payload)
             SELECT r.id,?2,
                coalesce((SELECT max(id) FROM run_steps WHERE run_id=r.id),0),
                coalesce((SELECT max(id) FROM supervisor_events WHERE run_id=r.id),0),?3
             FROM runs r WHERE r.id=?1 AND NOT r.detached AND r.status IN ('queued','running')
             RETURNING id",
            params![run, lane, Value::Array(items)],
            |_| Ok(()),
        )
    }

    /// 复盘限本轮原模型和当前调度授权。明确绑定的自动计划按投递时指定的模型判断。
    /// 第二项标记是否来自这类计划，便于默认模型变化时仅撤销受影响的复盘。
    pub fn supervisor_review_access(
        &self,
        run: i64,
        scope: &str,
        model: &str,
    ) -> Result<Option<(String, bool)>> {
        self.review_access(run, Some(scope), Some(model))
    }

    // 分段读取已经持有完整授权串，包括实际授权的模型和工作区指纹。
    fn review_access(
        &self,
        run: i64,
        scope: Option<&str>,
        model: Option<&str>,
    ) -> Result<Option<(String, bool)>> {
        self.db().query_row(
            "SELECT json_array(t.task_id,t.scope,a.id,c.project_id,r.workspace_id,
                coalesce(json_extract(a.preferences,'$.history_mode'),'same'),json_extract(s.state,'$.policy.version'),
                coalesce(json_extract(q.payload,'$.inference.model'),a.model)),
                json_type(q.payload,'$.inference.model') IS 'text'
             FROM runs r JOIN conversations c ON c.id=r.conversation_id JOIN agents a ON a.id=r.agent_id
             JOIN task_rounds t ON t.run_id=r.id JOIN supervisor_states s ON s.run_id=r.id
             LEFT JOIN session_deliveries d ON d.run=r.id AND d.agent=a.id AND d.chat=c.id
             LEFT JOIN run_requests q ON q.run_id=d.run
             WHERE r.id=?1 AND NOT r.detached AND NOT a.deleted AND length(t.scope)>0
               AND (?2 IS NULL OR t.scope=?2)
               AND (?3 IS NULL OR coalesce(json_extract(q.payload,'$.inference.model'),a.model)=?3)
               AND r.status IN ('succeeded','failed') AND json_extract(s.state,'$.policy.enabled')=1
               AND json_extract(s.state,'$.policy.reflection')=1",
            params![run, scope,model],
            |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()
    }

    #[cfg(test)]
    pub fn supervisor_review_pages(&self, run: i64) -> Result<Vec<Value>> {
        let Some((access, _)) = self.review_access(run, None, None)? else {
            return Ok(vec![]);
        };
        let pages = self.prepare_review_pages(run, &access, || false)?;
        (1..=pages.len()).map(|i| pages.page(i)).collect()
    }

    /// 短查询间归还主库连接。页暂存在 SQLite 自行清理的临时库中，按需读取。
    pub fn prepare_review_pages(
        &self,
        run: i64,
        access: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<ReviewPages> {
        let ensure = || {
            if cancelled()
                || self
                    .review_access(run, None, None)?
                    .is_none_or(|(current, _)| current != access)
            {
                return Err(rusqlite::Error::InvalidQuery);
            }
            Ok(())
        };
        ensure()?;
        let mut pages = Pages::new()?;
        let rounds = self.db().prepare_cached(
            "SELECT current.task_id,t.run_id,t.ordinal,
                    t.run_id=?1 OR coalesce(json_extract(a.preferences,'$.history_mode'),'same')='same'
             FROM task_rounds current JOIN runs active ON active.id=current.run_id
             JOIN agents a ON a.id=active.agent_id
             JOIN task_rounds t ON t.task_id=current.task_id AND t.ordinal<=current.ordinal
             JOIN runs r ON r.id=t.run_id JOIN supervisor_states s ON s.run_id=r.id
             WHERE current.run_id=?1 AND t.scope=current.scope AND r.agent_id=active.agent_id
               AND r.conversation_id=active.conversation_id AND r.workspace_id IS active.workspace_id
               AND r.status IN ('succeeded','failed') AND NOT r.detached
               AND json_extract(s.state,'$.policy.enabled')=1 AND json_extract(s.state,'$.policy.reflection')=1
               AND (r.id=?1 OR coalesce(json_extract(a.preferences,'$.history_mode'),'same') IN ('dialogue','same'))
             ORDER BY t.ordinal",
        )?.query_map([run], |row| {
            let task: i64 = row.get(0)?;
            let run: i64 = row.get(1)?;
            let ordinal: i64 = row.get(2)?;
            let execution: bool = row.get(3)?;
            Ok((task, run, ordinal, execution))
        })?.collect::<Result<Vec<_>>>()?;
        for (task, id, round, execution) in rounds {
            ensure()?;
            pages.output.task = task;
            pages.round = round;
            pages.run = id;
            let (request, answer) = self.db().query_row(
                "SELECT r.status,r.input,json_extract(q.payload,'$.acceptance'),
                    CASE WHEN r.status='succeeded' THEN m.payload END
                 FROM runs r JOIN run_requests q ON q.run_id=r.id
                 LEFT JOIN messages m ON m.conversation_id=r.conversation_id AND m.position=r.final_position
                    AND m.agent_id=r.agent_id AND m.stopped_run IS NULL WHERE r.id=? AND NOT r.detached",
                [id], |row| {
                    let request = json!({
                        "kind": "request", "status": row.get::<_, String>(0)?,
                        "input": row.get::<_, String>(1)?, "acceptance": row.get::<_, Option<String>>(2)?
                    });
                    let answer: Option<Value> = row.get(3)?;
                    Ok((request, answer))
                },
            )?;
            pages.push(request)?;
            // 讨论和任务目标分开复盘。只在允许回顾执行时提供介入理由，不读取私有工作区。
            for mut item in self.discussions(id)? {
                if item["status"] == "pending" {
                    continue;
                }
                item["kind"] = json!("discussion");
                if let Some(fields) = item.as_object_mut() {
                    fields.remove("instruction");
                    if !execution {
                        fields.remove("agents");
                        fields.remove("reason");
                        fields.remove("ordinal");
                        fields.remove("revisit_after");
                        fields.remove("deadline_batch");
                    }
                }
                pages.push(item)?;
            }
            let steering = self.db().prepare_cached(
                "SELECT s.ordinal,s.message,d.id FROM run_steering s
                 LEFT JOIN run_discussions d ON d.run_id=s.run_id AND d.ordinal=s.ordinal
                 WHERE s.run_id=? AND (d.id IS NULL OR ?) ORDER BY s.ordinal",
            )?.query_map(params![id,execution], |row| {
                let mut record = json!({"kind": "steering", "ordinal": row.get::<_, i64>(0)?, "message": row.get::<_, String>(1)?});
                if let Some(discussion) = row.get::<_, Option<i64>>(2)? {
                    record["source"] = json!("supervisor");
                    record["discussion_id"] = json!(discussion);
                }
                Ok(record)
            })?.collect::<Result<Vec<_>>>()?;
            for entry in steering {
                pages.push(entry)?;
            }
            if execution {
                for agent in self.discussion_agents(id)? {
                    ensure()?;
                    if agent["status"] == "completed" {
                        // 仅在复盘执行已获授权时补充独立执行者的最终简报，排除私有参数和过程材料。
                        pages.push(json!({"kind":"discussion_agent","id":agent["id"],
                            "discussion_id":agent["discussion_id"],"status":agent["status"],
                            "report":agent["detail"]["report"]}))?;
                    }
                }
                pages.execution(self, &ensure)?;
            }
            if let Some(answer) = answer
                && answer["role"] == "assistant"
                && let Some(body) = text(&answer["content"])
            {
                pages.push(json!({"kind":"answer","content":body}))?;
            }
        }
        ensure()?;
        pages.flush()?;
        pages.output.run = run;
        Ok(pages.output)
    }
}

/// 此临时库只在一次复盘期间存在，保存已经脱敏的页和中间摘要，便于回查原文。
pub struct ReviewPages {
    db: Connection,
    count: usize,
    task: i64,
    run: i64,
}
impl ReviewPages {
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
    /// 页码从一开始，与发给模型的序号一致。
    pub fn page(&self, index: usize) -> Result<Value> {
        self.db.query_row("SELECT body FROM pages WHERE id=?", [index as i64], |r| Ok(json!({
            "task_id":self.task,"run_id":self.run,"page":index,"pages":self.count,"records":r.get::<_,Value>(0)?
        })))
    }
    pub fn remember_summary(&self, index: usize, summary: &str) -> Result<()> {
        self.db.execute(
            "UPDATE pages SET summary=?2 WHERE id=?1",
            params![index as i64, summary],
        )?;
        Ok(())
    }
    /// 按原记录还原分片，再做候选原文检查，包含跨分页、JSON 转义及中间摘要。
    pub fn any_source(&self, mut matches: impl FnMut(&Value) -> bool) -> Result<bool> {
        let mut stmt = self
            .db
            .prepare("SELECT body,summary FROM pages ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut fragment = String::new();
        while let Some(row) = rows.next()? {
            if let Some(summary) = row.get::<_, Option<String>>(1)?
                && matches(&Value::String(summary))
            {
                return Ok(true);
            }
            let body: Value = row.get(0)?;
            for item in body.as_array().ok_or(rusqlite::Error::InvalidQuery)? {
                if let Some(raw) = item["fragment"].as_str() {
                    fragment.push_str(raw);
                    if item["last"] == true {
                        let record: Value = serde_json::from_str(&fragment)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?;
                        if matches(&record) {
                            return Ok(true);
                        }
                        fragment.clear();
                    }
                } else if matches(item) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

struct Pages {
    run: i64,
    round: i64,
    output: ReviewPages,
    records: Vec<Value>,
    size: usize,
}

// 只取可比较的资源事实。choices、目录说明、个人策略和请求原文不在白名单内。
fn select(value: &Value, fields: &[&str]) -> Value {
    let mut result = json!({});
    for field in fields {
        if let Some(v) = value.get(*field)
            && !v.is_null()
        {
            result[*field] = v.clone();
        }
    }
    result
}

fn resources(value: &Value) -> Value {
    let mut data = select(
        value,
        &[
            "model",
            "effort",
            "context_tokens",
            "context_limit",
            "growth_tokens",
            "turns",
            "receipts",
            "auto_reads",
            "compactions",
            "compression",
            "targets",
            "remaining",
            "meter",
            "available_slots",
            "cause",
        ],
    );
    if let (Some(tokens), Some(limit)) = (
        data["context_tokens"].as_u64(),
        data["context_limit"].as_u64(),
    ) && limit > 0
    {
        data["context_percent"] = json!((10000.0 * tokens as f64 / limit as f64).round() / 100.0);
    }
    data
}

/// 区分决策前已观测到的资源和调度者要求的变更。实际是否发生要由后面的执行步骤核实。
fn event_record(id: i64, event: &Value) -> Value {
    let mut record = select(
        event,
        &[
            "event",
            "action",
            "applied_knowledge",
            "recalled_knowledge",
            "knowledge_versions",
            "knowledge_reason",
            "reason",
            "expected",
            "message",
            "status",
            "generation",
            "batches",
            "mode",
            "wake",
            "execution_policy",
            "groups",
            "groups_changed",
            "branch_groups",
            "jobs",
            "parallelism",
            "revision",
            "stage",
            "evidence_batches",
            "materials",
        ],
    );
    record["kind"] = json!("event");
    record["id"] = json!(id);
    if event["event"] == "observation" {
        record["intervention"] = json!(false);
    }
    let observation = &event["observation"];
    record["cause"] = observation["cause"].clone();
    record["observed"] = select(
        observation,
        &[
            "batch",
            "failures",
            "repeat",
            "critical",
            "tools",
            "effective_mode",
            "user_ceiling",
            "limit",
            "verification",
        ],
    );
    record["observed"]["resources"] = resources(&observation["resources"]);
    record["resources"] = resources(&event["resources"]);
    record["report"] = select(
        &event["report"],
        &["progress", "evidence", "next", "blocked"],
    );
    record
}

// 不为没有发生的行为重复发送空字段。false 和 0 仍是有用的证据。
fn compact(record: &mut Value) {
    if let Value::Object(fields) = record {
        fields.retain(|_, v| {
            compact(v);
            !v.is_null()
                && !v.as_object().is_some_and(|o| o.is_empty())
                && !v.as_array().is_some_and(|a| a.is_empty())
        });
    }
}

impl Pages {
    fn new() -> Result<Self> {
        let db = Connection::open("")?;
        db.execute_batch(
            "CREATE TABLE pages(id INTEGER PRIMARY KEY,body TEXT NOT NULL,summary TEXT); BEGIN",
        )?;
        Ok(Self {
            run: 0,
            round: 0,
            output: ReviewPages {
                db,
                count: 0,
                task: 0,
                run: 0,
            },
            records: vec![],
            size: 0,
        })
    }

    fn execution(&mut self, store: &SqliteStore, ensure: &impl Fn() -> Result<()>) -> Result<()> {
        // 排序时只读取位置与主键，工具大字段另按小批取出，解码和切页均在主库锁外进行。
        let order = store.db().prepare_cached(
            "SELECT s.id cursor,0 event_no,0 category,s.id FROM run_steps s WHERE s.run_id=?1 AND s.name NOT IN ('supervisor_review_page','supervisor_reflection','supervisor_experiment')
             UNION ALL SELECT coalesce(json_extract(event,'$.step_cursor'),0),id,1,id FROM supervisor_events
                   WHERE run_id=?1 AND json_extract(event,'$.event') NOT IN ('checkpoint','experiment')
             UNION ALL SELECT step_cursor,event_cursor,2,id FROM agent_traces WHERE run_id=?1 ORDER BY 1,2,3,4")?
             .query_map([self.run], |row| Ok((row.get::<_, i64>(2)?, row.get::<_, i64>(3)?)))?
             .collect::<Result<Vec<_>>>()?;
        for batch in order.chunks(8) {
            ensure()?;
            let records = {
                let db = store.db();
                batch.iter().map(|&(kind, id)| {
                    let sql = match kind {
                        0 => "SELECT json_object('kind','step','step',s.id,'worker',s.worker_step,'category',s.kind,
                            'name',s.name,'status',s.status,'call_id',s.call_id,'model',u.model,
                            'tokens',json_extract(u.meter,'$.tokens'),
                            'resources',CASE WHEN s.kind='model' AND json_valid(s.detail) THEN json_extract(s.detail,'$.resources') END,
                            'parallel',CASE WHEN s.name='supervisor_parallel_result' AND json_valid(s.result) THEN json_extract(s.result,'$.jobs') END)
                            FROM run_steps s LEFT JOIN model_usage u ON u.step_id=s.id WHERE s.id=?",
                        1 => "SELECT event FROM supervisor_events WHERE id=?",
                        _ => "SELECT json_object('kind','trace','id',id,'lane',lane,'messages',json(payload)) FROM agent_traces WHERE id=?",
                    };
                    db.prepare_cached(sql)?.query_row([id], |row| {
                        Ok((kind, id, row.get::<_, String>(0)?))
                    })
                }).collect::<Result<Vec<_>>>()?
            };
            for (kind, id, raw) in records {
                let mut record: Value =
                    serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
                match kind {
                    0 => record["resources"] = resources(&record["resources"]),
                    1 => record = event_record(id, &record),
                    _ => {}
                }
                compact(&mut record);
                self.push(record)?;
            }
        }
        Ok(())
    }

    fn push(&mut self, mut value: Value) -> Result<()> {
        value["round"] = json!(self.round);
        value["run_id"] = json!(self.run);
        scrub(&mut value);
        let serialized = value.to_string();
        if serialized.len() <= PAGE_BYTES - 256 {
            return self.append(value, serialized.len());
        }
        // JSON 文本再次封装时引号、反斜线最多占两字节。按 UTF-8 边界拆分，不静默截掉尾页。
        let mut tail = serialized.as_str();
        let mut part = 0;
        while !tail.is_empty() {
            let n = tail.floor_char_boundary((PAGE_BYTES - 1024) / 2);
            let (fragment, next) = tail.split_at(n);
            part += 1;
            let item = json!({"kind":value["kind"],"round":self.round,"run_id":self.run,
                "part":part,"last":next.is_empty(),"fragment":fragment});
            let size = item.to_string().len();
            self.append(item, size)?;
            tail = next;
        }
        Ok(())
    }

    fn append(&mut self, record: Value, size: usize) -> Result<()> {
        if self.size + size + 1 > PAGE_BYTES - 192 {
            self.flush()?;
        }
        self.size += size + 1;
        self.records.push(record);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if !self.records.is_empty() {
            let records = Value::Array(std::mem::take(&mut self.records));
            self.output
                .db
                .execute("INSERT INTO pages(body) VALUES(?)", [records])?;
            self.output.count += 1;
            self.size = 0;
        }
        Ok(())
    }
}
