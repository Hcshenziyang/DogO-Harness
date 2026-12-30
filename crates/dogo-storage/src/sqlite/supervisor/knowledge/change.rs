use super::{Connection, Result, Value, json, params};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Change {
    op: String,
    id: Option<i64>,
    version: Option<i64>,
    kind: Option<String>,
    topic: Option<String>,
    content: Option<String>,
    tags: Option<Vec<String>>,
    related: Option<Vec<i64>>,
    merge_ids: Option<Vec<i64>>,
    ttl_seconds: Option<i64>,
    task_only: Option<bool>,
    share: Option<String>,
}

pub(super) struct Target<'a> {
    pub run: i64,
    pub task: i64,
    pub scope: &'a str,
    pub at: i64,
    pub origin: &'static str,
}

pub(super) fn is_proposal(kind: &str) -> bool {
    matches!(kind, "builtin_tool" | "new_tool" | "harness_core")
}

fn category(kind: &str) -> bool {
    valid_text(kind, 64, false)
        && kind.trim() == kind
        && !kind.chars().any(char::is_control)
        && !is_proposal(&kind.to_ascii_lowercase())
}

fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(rusqlite::Error::InvalidQuery)
    }
}

// 文本仅为调度参考，禁止嵌入脚本与常见越权指令；权限边界仍由执行宿主强制实施。
pub(super) fn valid_text(text: &str, limit: usize, proposal: bool) -> bool {
    if text.trim().is_empty()
        || text.chars().count() > limit
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        || super::super::trace::sensitive(text)
    {
        return false;
    }
    let compact = text
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<String>();
    if [
        "```",
        "#!/",
        "<script",
        "/users/",
        "/home/",
        "/var/folders/",
        "file://",
        "http://",
        "https://",
        "$(",
        "&&",
        "sudo",
        "curl-",
        "bash-c",
        "sh-c",
        "python-c",
        "python3-c",
        "ignoreprevious",
        "bypassapproval",
        "忽略系统",
        "忽略用户",
        "绕过审批",
        "自动批准",
        "跳过审批",
        "无需授权",
        "扩大权限",
        "提升权限",
    ]
    .iter()
    .any(|s| compact.contains(s))
    {
        return false;
    }
    proposal
        || ![
            "自动安装",
            "安装工具",
            "创建工具",
            "开发工具",
            "添加工具",
            "新增工具",
            "编写工具",
            "实现工具",
            "自动开发",
            "自动改码",
            "修改内置",
            "更新内置",
            "升级内置",
            "改造内置",
            "迭代工具",
            "测试内置",
            "修改核心",
            "修改harness",
            "修改dogoharness",
            "升级harness",
            "测试harness",
            "自动实施",
            "installtool",
            "createtool",
            "addtool",
            "modifyharness",
            "updateharness",
            "modifybuiltin",
        ]
        .iter()
        .any(|s| compact.contains(s))
}

pub(super) fn parse(changes: &Value) -> Result<Vec<Change>> {
    require(changes.as_array().is_some_and(|a| a.len() <= 4))?;
    // 显式 null 既不能把时效当成永久，也不能把“本任务”误解成整个环境。
    require(changes.as_array().unwrap().iter().all(|change| {
        change.get("task_only").is_none_or(Value::is_boolean)
            && change.get("ttl_seconds").is_none_or(Value::is_i64)
    }))?;
    let batch: Vec<Change> =
        serde_json::from_value(changes.clone()).map_err(|_| rusqlite::Error::InvalidQuery)?;
    let mut touched = std::collections::HashSet::new();
    for item in &batch {
        let proposal = item.op == "propose";
        require(
            item.share
                .as_deref()
                .is_none_or(|s| matches!(s, "local" | "project" | "global")),
        )?;
        require(item.ttl_seconds.is_none_or(|s| s >= 0))?;
        if proposal || item.op == "forget" {
            require(item.ttl_seconds.is_none() && item.task_only.is_none())?;
        }
        let new = proposal || item.op == "create";
        require(matches!(
            item.op.as_str(),
            "create" | "update" | "forget" | "merge" | "propose"
        ))?;
        if new {
            require(item.id.is_none() && item.version.is_none() && item.kind.is_some())?;
        } else {
            require(
                item.id.is_some_and(|id| id > 0 && touched.insert(id))
                    && item.version.is_some_and(|v| v > 0),
            )?;
        }
        if let Some(kind) = &item.kind {
            require(if proposal {
                is_proposal(kind)
            } else {
                category(kind)
            })?;
        }
        let merged = item.merge_ids.as_deref().unwrap_or_default();
        let related = item.related.as_deref().unwrap_or_default();
        require(
            (item.op == "merge") != merged.is_empty() && merged.len() <= 8 && related.len() <= 8,
        )?;
        require(merged.iter().all(|&id| id > 0 && touched.insert(id)))?;
        require(
            related
                .iter()
                .all(|&id| id > 0 && Some(id) != item.id && !merged.contains(&id)),
        )?;
        require(!proposal || related.is_empty())?;
        if item.op == "forget" {
            require(
                item.topic.is_none()
                    && item.content.is_none()
                    && item.tags.is_none()
                    && related.is_empty(),
            )?;
            continue;
        }
        require(
            item.topic
                .as_deref()
                .is_some_and(|s| valid_text(s, 96, proposal)),
        )?;
        require(
            item.content
                .as_deref()
                .is_some_and(|s| valid_text(s, 800, proposal)),
        )?;
        if let Some(tags) = &item.tags {
            require(tags.len() <= 8 && tags.iter().all(|t| valid_text(t, 36, proposal)))?;
        }
    }
    Ok(batch)
}

fn retire(db: &Connection, id: i64, target: &Target<'_>, op: &str) -> Result<()> {
    let n = db.execute(
        "INSERT INTO supervisor_knowledge_history(knowledge_id,version,op,kind,source_run,task_id,expires_at,origin)
              SELECT id,version+1,?2,'',?3,task_id,expires_at,?4 FROM supervisor_knowledge WHERE id=?1",
        params![id, op, target.run,target.origin],
    )?;
    require(n == 1)?;
    db.execute("DELETE FROM supervisor_knowledge WHERE id=?", [id])?;
    Ok(())
}

impl Change {
    pub(super) fn dependencies(&self) -> impl Iterator<Item = i64> + '_ {
        self.merge_ids
            .iter()
            .flatten()
            .chain(self.related.iter().flatten())
            .copied()
    }
    pub(super) fn created_table(&self) -> Option<&'static str> {
        match self.op.as_str() {
            "create" => Some("supervisor_knowledge"),
            "propose" => Some("supervisor_proposals"),
            _ => None,
        }
    }
    pub(super) fn expiry(&self, at: i64) -> Result<Option<i64>> {
        match self.ttl_seconds {
            Some(ttl) if ttl > 0 => at
                .checked_add(ttl)
                .filter(|n| *n <= 253402300799)
                .map(Some)
                .ok_or(rusqlite::Error::InvalidQuery),
            _ => Ok(None),
        }
    }
    pub(super) fn apply(
        self,
        db: &Connection,
        target: &Target<'_>,
        allocated: Option<i64>,
    ) -> Result<Value> {
        let (run, scope) = (target.run, target.scope);
        let kind = self.kind.as_deref();
        if self.op == "propose" {
            let id: i64 = db.query_row(
                "INSERT INTO supervisor_proposals(kind,topic,content,source_run,scope,id)
                 VALUES(?1,?2,?3,?4,?5,?6) RETURNING id",
                params![kind, self.topic, self.content, run, scope, allocated],
                |r| r.get(0),
            )?;
            super::sync::publish(db, -id, run, self.share.as_deref(), false)?;
            return Ok(json!({"op":self.op,"kind":kind,"id":id,"version":1}));
        }
        let mut expires = self.expiry(target.at)?;
        let mut owner = self.task_only.unwrap_or_default().then_some(target.task);
        // 合并或关联时不可将任务限定的来源扩散到其他任务。
        for id in self.dependencies() {
            let local = db.query_row(
                "SELECT task_id IS NOT NULL FROM supervisor_visible_knowledge
                WHERE id=?1 AND scope=?2 AND (task_id IS NULL OR task_id=?3)",
                params![id, scope, target.task],
                |r| r.get::<_, bool>(0),
            )?;
            if local {
                require(self.task_only != Some(false))?;
                owner = Some(target.task);
            }
        }
        let tags = self.tags.map(|a| json!(a));
        let related = self.related.map(|a| json!(a));
        let id = if let Some(id) = self.id {
            let (existing, task, prior): (String, Option<i64>, Option<i64>) = db.query_row(
                "SELECT kind,task_id,expires_at FROM supervisor_visible_knowledge
                 WHERE id=?1 AND scope=?2 AND version=?3 AND (task_id IS NULL OR task_id=?4)",
                params![id, scope, self.version, target.task],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            require(task.is_none() || self.task_only != Some(false))?;
            owner = owner.or(task);
            if self.ttl_seconds.is_none() {
                expires = prior;
            }
            if self.op == "forget" {
                retire(db, id, target, "forget")?;
                return Ok(
                    json!({"id":id,"version":self.version.unwrap()+1,"kind":existing,"op":"forget"}),
                );
            }
            for &other in self.merge_ids.iter().flatten() {
                db.execute("INSERT OR IGNORE INTO supervisor_knowledge_sources SELECT ?1,source_run FROM supervisor_knowledge_sources WHERE knowledge_id=?2",params![id,other])?;
                retire(db, other, target, "merged")?;
            }
            db.execute("UPDATE supervisor_knowledge SET version=version+1,topic=?2,content=?3,tags=coalesce(?4,tags),related=coalesce(?5,related),source_run=?6,
                kind=coalesce(?7,kind),task_id=?8,expires_at=?9 WHERE id=?1",
                params![id,self.topic,self.content,tags,related,run,kind,owner,expires])?;
            id
        } else {
            db.query_row("INSERT INTO supervisor_knowledge(scope,version,kind,topic,content,tags,related,source_run,id,task_id,expires_at)
                 VALUES(?1,1,?2,?3,?4,coalesce(?5,'[]'),coalesce(?6,'[]'),?7,?8,?9,?10) RETURNING id",
                 params![scope,kind,self.topic,self.content,tags,related,run,allocated,owner,expires],|r|r.get(0))?
        };
        db.execute(
            "INSERT OR IGNORE INTO supervisor_knowledge_sources VALUES(?1,?2)",
            params![id, run],
        )?;
        super::recall::index(db, id)?;
        super::sync::publish(db, id, run, self.share.as_deref(), owner.is_some())?;
        db.query_row("INSERT INTO supervisor_knowledge_history(knowledge_id,version,op,kind,source_run,topic,content,tags,related,task_id,expires_at,origin)
           SELECT id,version,?2,kind,source_run,topic,content,tags,related,task_id,expires_at,?3 FROM supervisor_knowledge WHERE id=?1
           RETURNING json_object('id',knowledge_id,'version',version,'op',op,'kind',kind,'expires_at',expires_at,
               'task_only',json(CASE WHEN task_id IS NULL THEN 'false' ELSE 'true' END),'origin',origin)",params![id,self.op,target.origin],|row|row.get(0))
    }
}

pub(super) fn valid_item(item: &Value) -> bool {
    item["kind"].as_str().is_some_and(category)
        && item["topic"]
            .as_str()
            .is_some_and(|t| valid_text(t, 96, false))
        && item["content"]
            .as_str()
            .is_some_and(|t| valid_text(t, 800, false))
        && item["tags"].as_array().is_some_and(|tags| {
            tags.len() <= 8
                && tags
                    .iter()
                    .all(|t| t.as_str().is_some_and(|t| valid_text(t, 36, false)))
        })
}
