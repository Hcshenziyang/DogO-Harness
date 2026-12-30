use super::SqliteStore;
use crate::agent::{Agent, AgentSettings, Preferences};
use rusqlite::{OptionalExtension, Result, Row, params};

impl SqliteStore {
    pub fn default_agent(&self) -> Result<i64> {
        self.db()
            .query_row("SELECT id FROM agents WHERE deleted=0", [], |row| {
                row.get(0)
            })
    }

    /// 运行时只复核授权，不为权限查询读取或回写 DogO 的 Markdown 文档。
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
            "SELECT id, model, instructions, memory, revision, preferences FROM agents WHERE deleted=0 AND id = ?1",
            [id],
            read_agent,
        )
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
        let old = tx.query_row("SELECT id, model, instructions, memory, revision, preferences FROM agents WHERE deleted=0 AND id=?1",[id],read_agent)?;
        let updated = tx
            .query_row(
                "UPDATE agents SET model = ?1, instructions = ?2, memory = ?3,
                preferences = ?6, revision = revision + 1 WHERE id = ?4 AND revision = ?5
             RETURNING id, model, instructions, memory, revision, preferences",
                params![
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
            model: row.get(1)?,
            instructions: row.get(2)?,
            memory: row.get(3)?,
            preferences: read_preferences(row, 5)?,
            tools: None,
        },
        revision: row.get(4)?,
    })
}

fn read_preferences(row: &Row<'_>, index: usize) -> Result<Preferences> {
    let raw = row.get(index)?;
    serde_json::from_value(raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_execution_identity_can_be_active() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "model")?;
        let id = store.default_agent()?;
        assert_eq!(store.agent(id)?.settings.model, "model");
        assert!(
            store
                .db()
                .execute("INSERT INTO agents(model) VALUES('second')", [])
                .is_err()
        );
        store
            .db()
            .execute("INSERT INTO agents(model,deleted) VALUES('second',1)", [])?;
        assert!(store.agent(2).is_err());
        assert!(store.tool_policy(2).is_err());
        assert!(store.create(2, None).is_err());
        assert_eq!(store.default_agent()?, id);
        Ok(())
    }
}
