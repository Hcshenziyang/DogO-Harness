use super::SqliteStore;
use crate::agent::{Agent, AgentSettings, AgentSummary, Preferences};
use rusqlite::{Connection, OptionalExtension, Result, Row, params};

/// 清理历史版本已移除的偏好字段，避免严格反序列化拒绝旧库中的助手配置。
pub(super) fn init(db: &Connection) -> Result<()> {
    if !db.column_exists(None, "agents", "deleted")? {
        db.execute_batch("ALTER TABLE agents ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS global_agent (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1),
        agent_id INTEGER NOT NULL REFERENCES agents(id)
    );",
    )?;
    const RETIRED: [&str; 4] = [
        "max_parallel",
        "step_limit",
        "timeout_seconds",
        "token_limit",
    ];
    let rows = db
        .prepare("SELECT id, preferences FROM agents")?
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut update = db.prepare("UPDATE agents SET preferences=?2 WHERE id=?1")?;
    for (id, raw) in rows {
        let Ok(mut preferences) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(fields) = preferences.as_object_mut() else {
            continue;
        };
        let before = fields.len();
        for key in RETIRED {
            fields.remove(key);
        }
        if fields.len() != before {
            update.execute(params![id, preferences.to_string()])?;
        }
    }
    Ok(())
}

fn explicit_default(db: &Connection) -> Result<Option<i64>> {
    db.query_row("SELECT agent_id FROM global_agent", [], |row| row.get(0))
        .optional()
}

fn set_default(db: &Connection, id: i64) -> Result<()> {
    db.query_row(
        "INSERT OR REPLACE INTO global_agent(singleton,agent_id)
         SELECT 1,id FROM agents WHERE id=?1 AND deleted=0 RETURNING agent_id",
        [id],
        |_| Ok(()),
    )
}

impl SqliteStore {
    pub fn current_default_agent(&self, startup: i64) -> Result<i64> {
        Ok(explicit_default(&self.db())?.unwrap_or(startup))
    }

    pub fn set_default_agent(&self, id: i64) -> Result<()> {
        set_default(&self.db(), id)
    }

    pub fn deleted_agent_names(&self) -> Result<std::collections::BTreeMap<i64, String>> {
        self.db()
            .prepare("SELECT id,name FROM agents WHERE deleted=1")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// 保留消息和运行记录的原作者。只交接会话后续的接收者，不迁移权限。
    pub fn delete_agent(&self, id: i64, startup: i64) -> Result<Option<&'static str>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.query_row(
            "SELECT id FROM agents WHERE id=? AND deleted=0",
            [id],
            |_| Ok(()),
        )?;
        let current = explicit_default(&tx)?.unwrap_or(startup);
        let Some(next) = tx
            .query_row(
                "SELECT id FROM agents WHERE id<>?1 AND deleted=0 ORDER BY id=?2 DESC,id LIMIT 1",
                params![id, current],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
        else {
            return Ok(Some("至少需要保留一个助手"));
        };
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs r JOIN conversations c ON c.id=r.conversation_id
             WHERE r.status IN ('queued','running','stopping','paused') AND
             (r.agent_id=?1 OR c.default_agent_id=?1
              OR EXISTS(SELECT 1 FROM run_steps WHERE run_id=r.id AND agent_id=?1)
              OR EXISTS(SELECT 1 FROM task_nodes WHERE run_id=r.id AND json_extract(stage,'$.agent_id')=?1)))
             OR EXISTS(SELECT 1 FROM schedules WHERE due>0 AND json_extract(spec,'$.agent_id')=?1)",
            [id], |r| r.get::<_,bool>(0)
        )? {
            return Ok(Some("助手仍有未结束的任务，请先结束任务"));
        }
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agents WHERE deleted=0 AND id<>?1 AND
             (json_extract(preferences,'$.resolver')=?1
              OR EXISTS(SELECT 1 FROM json_each(preferences,'$.teammates') WHERE value=?1)
              OR EXISTS(SELECT 1 FROM json_each(preferences,'$.workflow') WHERE json_extract(value,'$.agent_id')=?1)))",
            [id], |r| r.get::<_,bool>(0)
        )? {
            return Ok(Some("其他助手仍在协作配置中使用此助手，请先移除引用"));
        }
        if current == id || id == crate::agent::DEFAULT_AGENT_ID {
            set_default(&tx, next)?;
        }
        tx.execute(
            "UPDATE conversations SET default_agent_id=?2 WHERE default_agent_id=?1",
            params![id, next],
        )?;
        tx.execute(
            "UPDATE agents SET deleted=1, revision=revision+1 WHERE id=?",
            [id],
        )?;
        tx.execute("DELETE FROM command_grants WHERE agent_id=?", [id])?;
        tx.execute("DELETE FROM mcp_bindings WHERE agent_id=?", [id])?;
        tx.commit()?;
        Ok(None)
    }

    pub fn default_agent(&self, local: Option<&str>) -> Result<i64> {
        if let Some(id) = explicit_default(&self.db())? {
            return Ok(id);
        }
        let Some(model) = local else {
            return Ok(crate::agent::DEFAULT_AGENT_ID);
        };
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS local_default_agents (
            model TEXT PRIMARY KEY, agent_id INTEGER NOT NULL REFERENCES agents(id) ON DELETE CASCADE
        );")?;
        let existing = tx
            .query_row(
                "SELECT agent_id FROM local_default_agents JOIN agents ON agents.id=agent_id WHERE local_default_agents.model=?1 AND deleted=0",
                [model],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok(id);
        }
        tx.execute(
            "INSERT INTO agents (name, model) SELECT '本地', ?1
             WHERE NOT EXISTS (SELECT 1 FROM agents WHERE deleted=0 AND model = ?1)",
            [model],
        )?;
        let id = tx.query_row(
            "SELECT id FROM agents WHERE deleted=0 AND model=?1 ORDER BY id LIMIT 1",
            [model],
            |row| row.get::<_, i64>(0),
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO local_default_agents(model,agent_id) VALUES(?1,?2)",
            params![model, id],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// 侧栏只读取切换助手需要的信息。
    pub fn agents(&self) -> Result<Vec<AgentSummary>> {
        self.db()
            .prepare("SELECT id, name, model, coalesce(json_extract(preferences,'$.role'),''), (coalesce(json_array_length(preferences,'$.workflow'),0)>0 OR coalesce(json_extract(preferences,'$.auto_split'),0)) FROM agents WHERE deleted=0 ORDER BY id")?
            .query_map([], |row| {
                Ok(AgentSummary {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    model: row.get(2)?,role: row.get(3)?,has_workflow:row.get(4)?,
                })
            })?
            .collect()
    }

    /// 运行时只复核授权，不为权限查询读取或回写助手的 Markdown 文档。
    pub fn agent_preferences(&self, id: i64) -> Result<Preferences> {
        self.db().query_row(
            "SELECT preferences FROM agents WHERE deleted=0 AND id=?1",
            [id],
            |row| read_preferences(row, 0),
        )
    }

    pub fn agent(&self, id: i64) -> Result<Agent> {
        let db = self.db();
        self.sync_agent(&db, id)?;
        db.query_row(
            "SELECT id, name, model, instructions, memory, revision, preferences FROM agents WHERE deleted=0 AND id = ?1",
            [id],
            read_agent,
        )
    }

    pub fn create_agent(&self, settings: &AgentSettings) -> Result<Agent> {
        self.insert_agent(settings, None)
    }

    pub fn insert_agent(
        &self,
        settings: &AgentSettings,
        promotion: Option<(i64, i64, i64, i64)>,
    ) -> Result<Agent> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if let Some((chat, run, n, revision)) = promotion {
            let existing:Option<i64> = tx.query_row("SELECT p.agent_id FROM task_nodes n JOIN runs r ON n.run_id=r.id
                LEFT JOIN promoted_roles p ON p.run_id=n.run_id AND p.ordinal=n.ordinal
                WHERE r.conversation_id=? AND r.id=? AND n.ordinal=? AND n.revision=? AND n.status='completed' AND json_type(n.stage,'$.temporary')='object'",
                params![chat,run,n,revision],|r| r.get(0))?;
            if let Some(id) = existing {
                return tx.query_row("SELECT id,name,model,instructions,memory,revision,preferences FROM agents WHERE deleted=0 AND id=?",[id],read_agent);
            }
        }
        let agent=tx.query_row(
            "INSERT INTO agents (name, model, instructions, memory, preferences) VALUES (?1, ?2, ?3, ?4, ?5)
             RETURNING id, name, model, instructions, memory, revision, preferences",
            params![
                settings.name,
                settings.model,
                settings.instructions,
                settings.memory, preferences_json(settings)?
            ],
            read_agent,
        )?;
        if let Some(policy) = &settings.tools
            && !Self::write_policy(&tx, agent.id, policy)?
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let id = agent.id;
        if let Some((_, run, n, _)) = promotion {
            tx.execute(
                "INSERT INTO promoted_roles(run_id,ordinal,agent_id) VALUES(?,?,?)",
                params![run, n, id],
            )?;
        }
        self.commit_documents(
            tx,
            &[
                crate::workspace::Delta {
                    path: dogo_memory::agent_memory(id),
                    before: None,
                    after: Some(settings.memory.clone()),
                },
                crate::workspace::Delta {
                    path: dogo_memory::instructions(id),
                    before: None,
                    after: Some(settings.instructions.clone()),
                },
            ],
        )?;
        Ok(agent)
    }

    /// 同一份设置在两个标签页打开时，后提交的旧版本不会覆盖已经保存的笔记。
    pub fn update_agent(
        &self,
        id: i64,
        revision: i64,
        settings: &AgentSettings,
    ) -> Result<Option<Agent>> {
        let mut db = self.db();
        self.sync_agent(&db, id)?;
        let tx = db.transaction()?;
        let old = tx.query_row("SELECT id, name, model, instructions, memory, revision, preferences FROM agents WHERE deleted=0 AND id=?1",[id],read_agent)?;
        let updated = tx
            .query_row(
                "UPDATE agents SET name = ?1, model = ?2, instructions = ?3, memory = ?4,
                preferences = ?7, revision = revision + 1 WHERE id = ?5 AND revision = ?6
             RETURNING id, name, model, instructions, memory, revision, preferences",
                params![
                    settings.name,
                    settings.model,
                    settings.instructions,
                    settings.memory,
                    id,
                    revision,
                    preferences_json(settings)?
                ],
                read_agent,
            )
            .optional()?;
        if updated.is_none() {
            tx.query_row("SELECT id FROM agents WHERE id=?1", [id], |_| Ok(()))?;
        } else if let Some(policy) = &settings.tools
            && !Self::write_policy(&tx, id, policy)?
        {
            return Ok(None);
        }
        if updated.is_some() {
            self.commit_documents(
                tx,
                &[
                    super::documents::edit(
                        dogo_memory::agent_memory(id),
                        &old.settings.memory,
                        &settings.memory,
                    ),
                    super::documents::edit(
                        dogo_memory::instructions(id),
                        &old.settings.instructions,
                        &settings.instructions,
                    ),
                ],
            )?;
        }
        Ok(updated)
    }

    /// 另一回合或手动编辑已改过笔记时，保留先保存的内容。
    pub fn update_memory(&self, agent_id: i64, previous: &str, memory: &str) -> Result<bool> {
        let mut db = self.db();
        self.sync_agent(&db, agent_id)?;
        let tx = db.transaction()?;
        let changed = tx.execute(
            "UPDATE agents SET memory = ?3, revision = revision + 1
            WHERE deleted=0 AND id = ?1 AND memory = ?2",
            params![agent_id, previous, memory],
        )? == 1;
        if changed {
            self.commit_documents(
                tx,
                &[super::documents::edit(
                    dogo_memory::agent_memory(agent_id),
                    previous,
                    memory,
                )],
            )?;
        }
        Ok(changed)
    }
}

fn preferences_json(settings: &AgentSettings) -> Result<serde_json::Value> {
    serde_json::to_value(&settings.preferences)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn read_agent(row: &Row<'_>) -> Result<Agent> {
    Ok(Agent {
        id: row.get(0)?,
        settings: AgentSettings {
            name: row.get(1)?,
            model: row.get(2)?,
            instructions: row.get(3)?,
            memory: row.get(4)?,
            preferences: read_preferences(row, 6)?,
            tools: None,
        },
        revision: row.get(5)?,
    })
}

fn read_preferences(row: &Row<'_>, index: usize) -> Result<Preferences> {
    serde_json::from_str(&row.get::<_, String>(index)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_an_agent_preserves_authorship_and_reassigns_future_turns() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "model")?;
        assert!(store.delete_agent(1, 1)?.is_some());
        let chat = store.create(1, None)?.id;
        let next = store.default_agent(Some("second"))?;
        store.set_default_agent(next)?;
        assert_eq!(store.info(chat)?.default_agent_id, 1);
        let run = store.create_run(chat, 1, None, "原文", &serde_json::json!({}))?;
        assert!(store.delete_agent(1, 1)?.is_some());
        store.stop_active_run(run, &[], "", 0)?;
        assert!(store.delete_agent(1, 1)?.is_none());
        assert_eq!(store.info(chat)?.default_agent_id, next);
        let (history, _) = store.read_messages(chat)?;
        assert_eq!(history[0].payload["content"], "原文");
        assert_eq!(history[0].agent_id, 1);
        assert_eq!(store.deleted_agent_names()?[&1], "默认助手");
        assert!(store.agent(1).is_err());
        assert!(store.set_default_agent(1).is_err());
        assert!(store.create(1, None).is_err());
        assert!(store.update_conversation(chat, None, Some(1)).is_err());
        assert!(
            store
                .create_run(chat, 1, None, "stale", &serde_json::json!({}))
                .is_err()
        );
        assert!(store.delete_agent(next, 1)?.is_some());
        Ok(())
    }

    #[test]
    fn global_default_survives_restart_and_deletion() -> Result<()> {
        let path = std::env::temp_dir().join(format!("agent-{}.sqlite", uuid::Uuid::new_v4()));
        let store = SqliteStore::open(&path, "model")?;
        let local = store.default_agent(Some("local"))?;
        store.set_default_agent(local)?;
        drop(store);
        let store = SqliteStore::open(&path, "model")?;
        assert_eq!(store.default_agent(None)?, local);
        assert!(store.delete_agent(local, local)?.is_none());
        assert_eq!(store.current_default_agent(local)?, 1);
        drop(store);
        let store = SqliteStore::open(&path, "model")?;
        assert_eq!(store.default_agent(Some("local"))?, 1);
        assert_eq!(store.agents()?.len(), 1);
        drop(store);
        std::fs::remove_file(path).unwrap();
        Ok(())
    }

    #[test]
    fn retired_preferences_are_removed_without_losing_current_settings() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE agents(id INTEGER PRIMARY KEY, preferences TEXT NOT NULL);
             INSERT INTO agents VALUES(1, '{\"role\":\"开发\",\"context_kib\":64,\"max_parallel\":2,\"step_limit\":64,\"timeout_seconds\":1800,\"token_limit\":0}');",
        )?;
        init(&db)?;
        init(&db)?;
        let raw: String = db.query_row("SELECT preferences FROM agents WHERE id=1", [], |r| {
            r.get(0)
        })?;
        let preferences: Preferences = serde_json::from_str(&raw).unwrap();
        assert_eq!(preferences.role, "开发");
        assert_eq!(preferences.context_kib, 64);
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        for key in [
            "max_parallel",
            "step_limit",
            "timeout_seconds",
            "token_limit",
        ] {
            assert!(value.get(key).is_none(), "{key}");
        }
        Ok(())
    }
}
