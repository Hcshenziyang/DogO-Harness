use super::SqliteStore;
use crate::agent::{Agent, AgentSettings, AgentSummary, Preferences};
use rusqlite::{Connection, OptionalExtension, Result, Row, params};

/// 清理历史版本已移除的偏好字段，避免严格反序列化拒绝旧库中的助手配置。
pub(super) fn init(db: &Connection) -> Result<()> {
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
        let changed = RETIRED.iter().fold(false, |changed, key| {
            fields.remove(*key).is_some() || changed
        });
        if changed {
            update.execute(params![id, preferences.to_string()])?;
        }
    }
    Ok(())
}

impl SqliteStore {
    pub fn default_agent(&self, local: Option<&str>) -> Result<i64> {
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
                "SELECT agent_id FROM local_default_agents WHERE model=?1",
                [model],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok(id);
        }
        tx.execute(
            "INSERT INTO agents (name, model) SELECT '本地', ?1
             WHERE NOT EXISTS (SELECT 1 FROM agents WHERE model = ?1)",
            [model],
        )?;
        let id = tx.query_row(
            "SELECT id FROM agents WHERE model=?1 ORDER BY id LIMIT 1",
            [model],
            |row| row.get::<_, i64>(0),
        )?;
        tx.execute(
            "INSERT INTO local_default_agents(model,agent_id) VALUES(?1,?2)",
            params![model, id],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// 侧栏只读取切换助手需要的信息。
    pub fn agents(&self) -> Result<Vec<AgentSummary>> {
        self.db()
            .prepare("SELECT id, name, model, coalesce(json_extract(preferences,'$.role'),''), (coalesce(json_array_length(preferences,'$.workflow'),0)>0 OR coalesce(json_extract(preferences,'$.auto_split'),0)) FROM agents ORDER BY id")?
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
        self.db()
            .query_row("SELECT preferences FROM agents WHERE id=?1", [id], |row| {
                read_preferences(row, 0)
            })
    }

    pub fn agent(&self, id: i64) -> Result<Agent> {
        let db = self.db();
        self.sync_agent(&db, id)?;
        db.query_row(
            "SELECT id, name, model, instructions, memory, revision, preferences FROM agents WHERE id = ?1",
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
                return tx.query_row("SELECT id,name,model,instructions,memory,revision,preferences FROM agents WHERE id=?",[id],read_agent);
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
        let old = tx.query_row("SELECT id, name, model, instructions, memory, revision, preferences FROM agents WHERE id=?1",[id],read_agent)?;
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
            WHERE id = ?1 AND memory = ?2",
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
