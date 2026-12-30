//! 只把调度者显式选择的已发布摘要交给同步插件。跨设备引用独立于本机运行外键。
use super::{
    Connection, OptionalExtension, Result, SqliteStore, Value, change, json, params, recall,
};
use rusqlite::Error;
use std::collections::BTreeSet;
use uuid::Uuid;

fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::InvalidQuery) }
}
fn alias(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}
fn allowed(db: &Connection) -> Result<bool> {
    db.prepare_cached("SELECT 1 FROM sync_state WHERE active=1 AND enabled=1")?
        .exists([])
}
fn mapping(db: &Connection, run: i64) -> Result<Option<String>> {
    db.query_row(
        "SELECT m.value FROM runs r JOIN conversations c ON c.id=r.conversation_id
        JOIN sync_state s JOIN json_each(s.projects) m ON m.key=CAST(c.project_id AS TEXT)
        WHERE r.id=? AND s.enabled=1 AND s.active=1",
        [run],
        |r| r.get(0),
    )
    .optional()
}

// 预演和发布复用同一个保存点。旧版知识及没有显式选择 share 的修订不会自动外发。
pub(super) fn publish(
    db: &Connection,
    id: i64,
    run: i64,
    share: Option<&str>,
    task_only: bool,
) -> Result<()> {
    let mut project = None;
    let scope = match share {
        Some(s @ ("global" | "project")) if !task_only && allowed(db)? => {
            if s == "project" {
                project = mapping(db, run)?;
                project.as_ref().map(|_| s)
            } else {
                Some(s)
            }
        }
        _ => None,
    };
    if let Some(s) = scope {
        db.execute("INSERT INTO sync_exports(knowledge_id,key,share,project) VALUES(?,?,?,?)
          ON CONFLICT(knowledge_id) DO UPDATE SET share=excluded.share,project=excluded.project,version=version+1",
          params![id,Uuid::new_v4().to_string(),s,project])?;
    } else {
        db.execute(
            "UPDATE sync_exports SET share=NULL,project=NULL,version=version+1
           WHERE knowledge_id=? AND share IS NOT NULL",
            [id],
        )?;
    }
    Ok(())
}

fn clear(db: &Connection) -> Result<()> {
    db.execute_batch("DELETE FROM sync_state; DELETE FROM sync_exports; DELETE FROM sync_terms; DELETE FROM sync_received;")
}

// 源会话移走、纠正或收权后，以更高的版本号传播撤回；即使删除发生在另一批请求途中也能重试。
fn reconcile(db: &Connection) -> Result<()> {
    db.execute(
        "UPDATE sync_exports AS x SET share=NULL,project=NULL,version=version+1
        WHERE x.share IS NOT NULL AND NOT EXISTS(
        SELECT 1 FROM sync_visible k JOIN runs r ON r.id=k.source_run
        JOIN conversations c ON c.id=r.conversation_id JOIN sync_state s
        WHERE k.id=x.knowledge_id AND r.status IN ('succeeded','failed')
        AND (x.share='global' OR EXISTS(SELECT 1 FROM json_each(s.projects) m
          WHERE m.key=CAST(c.project_id AS TEXT) AND m.value=x.project)))",
        [],
    )?;
    db.execute("DELETE FROM sync_terms WHERE knowledge_id IN (SELECT id FROM sync_received WHERE json_extract(body,'$.expires_at')<=unixepoch())",[])?;
    db.execute(
        "UPDATE sync_received SET body=NULL WHERE json_extract(body,'$.expires_at')<=unixepoch()",
        [],
    )?;
    Ok(())
}

impl SqliteStore {
    pub fn sync_bind(&self, device: Option<&str>) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if let Some(id) = device {
            require(Uuid::parse_str(id).is_ok())?;
            if !tx
                .prepare("SELECT 1 FROM sync_state WHERE device_id=?")?
                .exists([id])?
            {
                clear(&tx)?;
                tx.execute(
                    "INSERT INTO sync_state(singleton,device_id,active) VALUES(1,?,1)",
                    [id],
                )?;
            } else {
                tx.execute("UPDATE sync_state SET active=1", [])?;
            }
        } else {
            clear(&tx)?;
        }
        tx.commit()
    }

    pub fn sync_configure(&self, enabled: bool, projects: &Value) -> Result<()> {
        let map = projects.as_object().ok_or(Error::InvalidQuery)?;
        require(map.len() <= 128)?;
        let mut seen = BTreeSet::new();
        let mut db = self.db();
        let tx = db.transaction()?;
        for (id, name) in map {
            let label = name.as_str().ok_or(Error::InvalidQuery)?;
            require(
                alias(label)
                    && seen.insert(label)
                    && tx
                        .prepare_cached("SELECT 1 FROM projects WHERE CAST(id AS TEXT)=?")?
                        .exists([id])?,
            )?;
        }
        require(
            tx.execute(
                "UPDATE sync_state SET enabled=?,projects=? WHERE active=1",
                params![enabled, projects],
            )? == 1,
        )?;
        reconcile(&tx)?;
        tx.commit()
    }

    /// 快速轮询只检查待发送索引，不读会话、不发网络请求。
    pub fn sync_enabled(&self) -> bool {
        allowed(&self.db()).unwrap_or(false)
    }
    pub fn sync_dirty(&self) -> Result<bool> {
        let db = self.db();
        Ok(allowed(&db)?
            && db
                .prepare_cached("SELECT 1 FROM sync_exports WHERE ack<version LIMIT 1")?
                .exists([])?)
    }
    pub fn sync_summary(&self) -> Result<Value> {
        Ok(self.db().query_row("SELECT json_object('available',json('true'),'paired',json('true'),'enabled',json(CASE WHEN enabled THEN 'true' ELSE 'false' END),
          'projects',json(projects),'device_id',device_id,'last_sync',last_sync,
          'pending',(SELECT count(*) FROM sync_exports WHERE ack<version),
          'received',(SELECT count(*) FROM sync_received WHERE body IS NOT NULL AND coalesce(json_extract(body,'$.expires_at'),253402300799)>unixepoch()))
          FROM sync_state WHERE active=1",[],|row|row.get(0)).optional()?.unwrap_or_else(||json!({"available":true,"paired":false,"enabled":false,"pending":0,"received":0,"projects":{}})))
    }
    /// 用户手动查看共享清单。使用本地缓存，不发送模型请求。
    pub fn sync_items(&self) -> Result<Value> {
        let mut db = self.db();
        let tx = db.transaction()?;
        require(
            tx.prepare("SELECT 1 FROM sync_state WHERE active=1")?
                .exists([])?,
        )?;
        reconcile(&tx)?;
        let mut items = tx
            .prepare(
                "SELECT json_set(body,'$.direction',direction,'$.version',version,
                '$.record_type',coalesce(json_extract(body,'$.record_type'),'knowledge'))
            FROM (SELECT 'sent' direction,version,body FROM sync_payloads WHERE body IS NOT NULL
              UNION ALL SELECT 'received',version,body FROM sync_received WHERE body IS NOT NULL)
            ORDER BY direction, json_extract(body,'$.topic'), version DESC
            LIMIT 501",
            )?
            .query_map([], |r| r.get::<_, Value>(0))?
            .collect::<Result<Vec<_>>>()?;
        let truncated = items.len() > 500;
        items.truncate(500);
        tx.commit()?;
        Ok(json!({"items":items,"truncated":truncated}))
    }
    pub fn sync_batch(&self, device: &str) -> Result<Value> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let cursor: i64 = tx.query_row(
            "SELECT cursor FROM sync_state WHERE active=1 AND enabled=1 AND device_id=?",
            [device],
            |row| row.get(0),
        )?;
        reconcile(&tx)?;
        let changes: Vec<Value> = tx
            .prepare_cached(
                "SELECT json_object('key',key,'version',version,'body',json(body))
           FROM sync_payloads WHERE ack<version ORDER BY body IS NOT NULL,knowledge_id LIMIT 32",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        for item in &changes {
            require(item["body"].is_null() || valid(&item["body"]))?;
        }
        tx.commit()?;
        Ok(json!({"cursor":cursor,"changes":changes}))
    }

    /// 同一事务写入页面和游标。网络往返期间不持有主库锁，旧回执只确认自己发出的版本。
    pub fn sync_accept(&self, device: &str, batch: &Value, page: &Value) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let mut cursor: i64 = tx.query_row(
            "SELECT cursor FROM sync_state WHERE active=1 AND enabled=1 AND device_id=?",
            [device],
            |row| row.get(0),
        )?;
        require(batch["cursor"] == cursor)?;
        let events = page["events"].as_array().ok_or(Error::InvalidQuery)?;
        require(
            events.len() <= 64
                && page["more"].is_boolean()
                && (!events.is_empty() || page["more"] == false),
        )?;
        for event in events {
            let seq = event["seq"].as_i64().ok_or(Error::InvalidQuery)?;
            let source = event["device_id"].as_str().ok_or(Error::InvalidQuery)?;
            let key = event["key"].as_str().ok_or(Error::InvalidQuery)?;
            let version = event["version"].as_i64().ok_or(Error::InvalidQuery)?;
            let body = event.get("body").ok_or(Error::InvalidQuery)?;
            require(
                seq > cursor
                    && version > 0
                    && Uuid::parse_str(source).is_ok()
                    && Uuid::parse_str(key).is_ok(),
            )?;
            cursor = seq;
            if device == source {
                continue;
            }
            if body.is_null() {
                if let Some(id)=tx.query_row("INSERT INTO sync_received(device_id,key,version,seq,body) VALUES(?,?,?,?,NULL)
                  ON CONFLICT(device_id,key) DO UPDATE SET body=NULL,seq=excluded.seq,version=excluded.version
                  WHERE sync_received.version<=excluded.version RETURNING id",params![source,key,version,seq],|r|r.get::<_,i64>(0)).optional()? {
                    tx.execute("DELETE FROM sync_terms WHERE knowledge_id=?",[id])?;
                }
                continue;
            }
            require(valid(body))?;
            let Some(id)=tx.query_row("INSERT INTO sync_received(device_id,key,version,seq,body) VALUES(?,?,?,?,?)
              ON CONFLICT(device_id,key) DO UPDATE SET version=excluded.version,seq=excluded.seq,body=excluded.body
              WHERE sync_received.version<excluded.version RETURNING id",params![source,key,version,seq,body],|row|row.get::<_,i64>(0)).optional()? else {continue;};
            tx.execute("DELETE FROM sync_terms WHERE knowledge_id=?", [id])?;
            // 人工提议绝不建立召回索引。
            if body["record_type"] == "proposal" {
                continue;
            }
            let text = format!(
                "{} {} {} {}",
                body["kind"], body["topic"], body["tags"], body["content"]
            );
            let mut insert =
                tx.prepare_cached("INSERT INTO sync_terms(knowledge_id,term) VALUES(?,?)")?;
            for term in recall::keywords(&text, 512) {
                insert.execute(params![id, term])?;
            }
        }
        require(page["cursor"] == cursor)?;
        for entry in batch["changes"].as_array().ok_or(Error::InvalidQuery)? {
            tx.execute(
                "UPDATE sync_exports SET ack=max(ack,?1) WHERE key=?2 AND version>=?1",
                params![entry["version"].as_i64(), entry["key"].as_str()],
            )?;
        }
        tx.execute(
            "UPDATE sync_state SET last_sync=unixepoch(), cursor=?",
            [cursor],
        )?;
        tx.execute(
            "DELETE FROM sync_exports WHERE share IS NULL AND ack=version",
            [],
        )?;
        tx.commit()
    }
}

fn valid(b: &Value) -> bool {
    let proposal = b["record_type"] == "proposal";
    let fields = if proposal {
        b["kind"].as_str().is_some_and(change::is_proposal)
            && b["topic"]
                .as_str()
                .is_some_and(|s| change::valid_text(s, 96, true))
            && b["content"]
                .as_str()
                .is_some_and(|s| change::valid_text(s, 800, true))
            && b["tags"] == json!([])
            && b["expires_at"].is_null()
    } else {
        change::valid_item(b) && b.get("record_type").is_none()
    };
    fields
        && b.as_object().is_some_and(|o| {
            o.len() == if proposal { 8 } else { 7 }
                && o.contains_key("project")
                && o.contains_key("expires_at")
        })
        && (b["expires_at"].is_null()
            || b["expires_at"]
                .as_i64()
                .is_some_and(|v| (0..=253402300799).contains(&v)))
        && ((b["scope"] == "global" && b["project"].is_null())
            || (b["scope"] == "project" && b["project"].as_str().is_some_and(alias)))
}

// 只按本次任务关键词检索；同名经验并存并标明来自其他设备，不覆盖本机条目。
pub(super) fn augment(
    db: &Connection,
    run: i64,
    scope: &str,
    terms: &Value,
    selected: &mut Vec<Value>,
    limit: usize,
    budget: usize,
) -> Result<()> {
    if !allowed(db)? {
        return Ok(());
    }
    let project = mapping(db, run)?;
    let mut stmt = db.prepare_cached(
        "SELECT k.id,k.version,k.body,count(*) score FROM json_each(?1) q
        JOIN sync_terms t ON t.term=q.value JOIN sync_received k ON k.id=t.knowledge_id
        WHERE (json_extract(k.body,'$.scope')='global' OR json_extract(k.body,'$.project')=?2)
        AND coalesce(json_extract(k.body,'$.expires_at'),253402300799)>unixepoch()
        GROUP BY k.id ORDER BY score DESC,k.seq DESC LIMIT 3",
    )?;
    let mut additions = vec![];
    let mut rows = stmt.query(params![terms, project])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let ver: i64 = row.get(1)?;
        let mut entry: Value = row.get(2)?;
        if !valid(&entry) || entry["record_type"] == "proposal" {
            continue;
        }
        entry.as_object_mut().unwrap().remove("project");
        entry["id"] = json!(id);
        entry["version"] = json!(ver);
        entry["source"] = json!("shared");
        entry["match"] = json!("keyword");
        entry["outcomes"] = recall::outcomes(db, scope, id, ver)?;
        if selected
            .iter()
            .chain(&additions)
            .any(|e| e["content"] == entry["content"])
        {
            continue;
        }
        additions.push(entry);
    }
    if !additions.is_empty() {
        let pos = selected
            .iter()
            .take_while(|k| k["match"] == "applied")
            .count()
            .max(1)
            .min(selected.len());
        selected.splice(pos..pos, additions);
        let mut remaining = budget;
        selected.retain(|item| {
            let n = item.to_string().len();
            if n > remaining {
                return false;
            }
            remaining -= n;
            true
        });
        selected.truncate(limit);
    }
    Ok(())
}
