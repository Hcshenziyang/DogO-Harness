use super::SqliteStore;
use crate::agent::ToolPolicy;
use dogo_mcp::{Binding, BindingStore, Catalog};
use rusqlite::{Connection, Result, params, types::Type};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS agent_tool_settings (
            agent_id INTEGER PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL, memory_update INTEGER NOT NULL,
            read_file INTEGER NOT NULL, write_file INTEGER NOT NULL, delegate_task INTEGER NOT NULL DEFAULT 0,
            run_command INTEGER NOT NULL DEFAULT 0, auto_directory_queries INTEGER NOT NULL DEFAULT 0, computer_use INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS mcp_bindings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            agent_id INTEGER NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            name TEXT NOT NULL, transport TEXT NOT NULL, catalog TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
            UNIQUE (agent_id, name)
        );"
    )?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_profile_keys (
        binding_id INTEGER PRIMARY KEY REFERENCES mcp_bindings(id) ON DELETE CASCADE,
        profile_key TEXT NOT NULL DEFAULT (lower(hex(randomblob(16)))) UNIQUE);
        INSERT OR IGNORE INTO mcp_profile_keys(binding_id) SELECT id FROM mcp_bindings;
        CREATE TRIGGER IF NOT EXISTS mcp_profile_created AFTER INSERT ON mcp_bindings
        BEGIN INSERT INTO mcp_profile_keys(binding_id) VALUES (NEW.id); END;",
    )?;
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_tool_settings') WHERE name='echo')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        db.execute_batch("ALTER TABLE agent_tool_settings DROP COLUMN echo")?;
    }
    let has_agent_root: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_tool_settings') WHERE name = 'workspace_root')",
        [],
        |row| row.get(0),
    )?;
    if has_agent_root {
        // 旧授权只允许一个助手目录；改为按项目选择目录后，需要重新授权文件工具。
        db.execute_batch(
            "UPDATE agent_tool_settings SET read_file = 0, write_file = 0, revision = revision + 1
             WHERE read_file != 0 OR write_file != 0;
             ALTER TABLE agent_tool_settings DROP COLUMN workspace_root;",
        )?;
    }
    for column in [
        "delegate_task",
        "run_command",
        "auto_directory_queries",
        "computer_use",
    ] {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_tool_settings') WHERE name = ?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            db.execute_batch(&format!(
                "ALTER TABLE agent_tool_settings ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0;"
            ))?;
        }
    }
    Ok(())
}

impl SqliteStore {
    pub fn tool_policy(&self, agent_id: i64) -> Result<ToolPolicy> {
        self.db().query_row(
            "SELECT coalesce(s.revision, 0), coalesce(s.memory_update, 0),
                    coalesce(s.read_file, 0), coalesce(s.write_file, 0), coalesce(s.delegate_task, 0),
                    coalesce(s.run_command, 0), coalesce(s.auto_directory_queries, 0), coalesce(s.computer_use, 0)
             FROM agents a LEFT JOIN agent_tool_settings s ON s.agent_id = a.id WHERE a.id = ?1 AND a.deleted=0",
            [agent_id],
            |r| {
                Ok(ToolPolicy {
                    revision: r.get(0)?,
                    memory_update: r.get(1)?,
                    read_file: r.get(2)?,
                    write_file: r.get(3)?,
                    delegate_task: r.get(4)?,
                    run_command: r.get(5)?,
                    auto_directory_queries: r.get(6)?,
                    computer_use: r.get(7)?,
                })
            },
        )
    }

    pub fn save_tool_policy(&self, agent_id: i64, policy: &ToolPolicy) -> Result<bool> {
        Self::write_policy(&self.db(), agent_id, policy)
    }

    pub(super) fn write_policy(
        db: &Connection,
        agent_id: i64,
        policy: &ToolPolicy,
    ) -> Result<bool> {
        let updated = db.execute(
            "INSERT INTO agent_tool_settings (agent_id, revision, memory_update, read_file, write_file, delegate_task, run_command, auto_directory_queries, computer_use)
             SELECT a.id, ?2 + 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9 FROM agents a
             LEFT JOIN agent_tool_settings s ON s.agent_id = a.id
             WHERE a.id = ?1 AND a.deleted=0 AND coalesce(s.revision, 0) = ?2
             ON CONFLICT(agent_id) DO UPDATE SET revision = excluded.revision,
                 memory_update = excluded.memory_update, read_file = excluded.read_file,
                 write_file = excluded.write_file, delegate_task = excluded.delegate_task,
                 run_command = excluded.run_command, auto_directory_queries = excluded.auto_directory_queries,
                 computer_use = excluded.computer_use",
            params![agent_id, policy.revision, policy.memory_update,
                policy.read_file, policy.write_file, policy.delegate_task, policy.run_command, policy.auto_directory_queries, policy.computer_use]
        )?;
        Ok(updated == 1)
    }
}
impl BindingStore for SqliteStore {
    type Error = rusqlite::Error;
    fn bindings(&self, agent_id: i64) -> Result<Vec<Binding>> {
        self.agent(agent_id)?;
        let db = self.db();
        let mut select = db.prepare(
            "SELECT id, name, transport, catalog, revision,profile_key
             FROM mcp_bindings JOIN mcp_profile_keys ON binding_id=id WHERE agent_id = ?1 ORDER BY id",
        )?;
        select
            .query_map([agent_id], |row| {
                let catalog = serde_json::from_str(&row.get::<_, String>(3)?).map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(e))
                })?;
                Ok(Binding {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    transport: row.get(2)?,
                    revision: row.get(4)?,
                    profile_key: row.get(5)?,
                    catalog,
                })
            })?
            .collect()
    }

    fn save_binding(
        &self,
        agent_id: i64,
        id: Option<i64>,
        name: &str,
        transport: &str,
        catalog: &Catalog,
        profile: Option<&str>,
    ) -> Result<(i64, i64, String)> {
        let catalog = serde_json::to_value(catalog)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        let mut db = self.db();
        let tx = db.transaction()?;
        let (id, revision) = if let Some(id) = id {
            tx.query_row(
                "UPDATE mcp_bindings SET transport = ?3, catalog = ?4, revision = revision + 1
                 WHERE agent_id = ?1 AND id = ?2 RETURNING id, revision",
                params![agent_id, id, transport, catalog],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        } else {
            tx.query_row(
                "INSERT INTO mcp_bindings (agent_id, name, transport, catalog)
                 SELECT id, ?2, ?3, ?4 FROM agents WHERE id=?1 AND deleted=0 RETURNING id, revision",
                params![agent_id, name, transport, catalog],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        }?;
        if let Some(key) = profile {
            tx.execute(
                "UPDATE mcp_profile_keys SET profile_key=? WHERE binding_id=?",
                params![key, id],
            )?;
        }
        let key = tx.query_row(
            "SELECT profile_key FROM mcp_profile_keys WHERE binding_id=?",
            [id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok((id, revision, key))
    }

    fn remove_binding(&self, agent_id: i64, id: i64) -> Result<bool> {
        Ok(self.db().execute(
            "DELETE FROM mcp_bindings WHERE agent_id = ?1 AND id = ?2",
            params![agent_id, id],
        )? == 1)
    }
}
