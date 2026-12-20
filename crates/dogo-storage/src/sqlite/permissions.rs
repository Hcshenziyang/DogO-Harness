//! 执行配置属于助手。临时授权还绑定实际工作目录、完整命令和隔离方式。
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    if db.column_exists(None, "command_grants", "project_id")? {
        // 旧授权只对指定项目有效，不能扩展给共用目录的其他会话。
        db.execute_batch(
            "DROP TRIGGER IF EXISTS expire_grants_on_policy_change;
             DROP TRIGGER IF EXISTS expire_grants_after_run;
             DROP TABLE command_grants;",
        )?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS execution_rules (
            agent_id INTEGER PRIMARY KEY REFERENCES agents(id) ON DELETE CASCADE,
            rules TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS command_grants (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
            agent_id INTEGER NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            command TEXT NOT NULL,
            run_id INTEGER REFERENCES runs(id) ON DELETE CASCADE,
            conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
            expires_at INTEGER NOT NULL, isolated INTEGER NOT NULL,
            scope TEXT NOT NULL CHECK (scope IN ('task','session','workspace')),
            CHECK ((scope='task') = (run_id IS NOT NULL)),
            CHECK ((scope='session') = (conversation_id IS NOT NULL))
        );
        CREATE INDEX IF NOT EXISTS grant_by_scope ON command_grants(agent_id,workspace_id);
        CREATE TRIGGER IF NOT EXISTS expire_grants_on_policy_change AFTER UPDATE ON agent_tool_settings
            BEGIN DELETE FROM command_grants WHERE agent_id=NEW.agent_id; END;
        CREATE TRIGGER IF NOT EXISTS expire_grants_on_policy_create AFTER INSERT ON agent_tool_settings
            BEGIN DELETE FROM command_grants WHERE agent_id=NEW.agent_id; END;
        CREATE TRIGGER IF NOT EXISTS expire_grants_after_run AFTER UPDATE OF status ON runs
            WHEN NEW.status IN ('succeeded','failed','cancelled','interrupted')
            BEGIN DELETE FROM command_grants WHERE run_id=NEW.id; END;",
    )?;
    if db.table_exists(None, "project_rules")? {
        migrate_project_rules(db)?;
    }
    Ok(())
}

/// 只继承限制。旧白名单、执行目标、传输清单和子助手放行项均不得扩展到其他目录。
fn migrate_project_rules(db: &Connection) -> Result<()> {
    // 原先必须隔离或在外部执行的助手，需用户重新开启命令，且默认保留沙箱。
    let isolated = ExecutionRules {
        revision: 1,
        sandbox: true,
        ..ExecutionRules::default()
    };
    db.execute(
        "INSERT INTO execution_rules(agent_id,rules)
         SELECT DISTINCT agent_id, ?1 FROM project_rules JOIN agents ON agents.id=agent_id
         WHERE json_extract(rules,'$.sandbox') OR json_extract(rules,'$.execution')<>''",
        [json!(isolated)],
    )?;
    // 同一助手在任一项目禁用过的能力都先关闭。原来未保存工具设置时，全部默认关闭。
    db.execute_batch(
        "INSERT OR IGNORE INTO agent_tool_settings(agent_id,revision,memory_update,read_file,write_file)
            SELECT agent_id,0,0,0,0 FROM execution_rules;
         WITH limits AS (
            SELECT agent_id,
                min(json_extract(rules,'$.read_file') IS NOT 0) AS read_file,
                min(json_extract(rules,'$.write_file') IS NOT 0) AS write_file,
                min(json_extract(rules,'$.memory_update') IS NOT 0) AS memory_update,
                min(json_extract(rules,'$.delegate_task') IS NOT 0) AS delegate_task,
                min(json_extract(rules,'$.run_command') IS NOT 0)
                    AND agent_id NOT IN (SELECT agent_id FROM execution_rules) AS run_command
            FROM project_rules GROUP BY agent_id
         )
         UPDATE agent_tool_settings AS s SET
            read_file=s.read_file AND l.read_file, write_file=s.write_file AND l.write_file,
            memory_update=s.memory_update AND l.memory_update,
            delegate_task=s.delegate_task AND l.delegate_task,
            run_command=s.run_command AND l.run_command,
            auto_directory_queries=s.auto_directory_queries AND l.run_command,
            revision=s.revision+1
         FROM limits AS l WHERE s.agent_id=l.agent_id
            AND NOT (l.read_file AND l.write_file AND l.memory_update AND l.delegate_task AND l.run_command);

         UPDATE mcp_bindings SET revision=revision+1, catalog=(
            SELECT json_group_object(key,json_set(value,'$.enabled',json('false')))
            FROM json_each(catalog)
         )
         WHERE agent_id IN (SELECT agent_id FROM project_rules WHERE json_extract(rules,'$.mcp')=0)
            AND EXISTS (SELECT 1 FROM json_each(catalog) WHERE json_extract(value,'$.enabled'));
         DROP TABLE project_rules;",
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionRules {
    pub revision: i64,
    pub sandbox: bool,
    pub child_commands: bool,
    pub child_mcp: bool,
    pub allow_commands: Vec<String>,
    pub execution: String,
    pub transfer: Vec<String>,
}

pub struct Grant<'a> {
    pub run: i64,
    pub agent: i64,
    pub workspace: i64,
    pub isolated: bool,
    pub command: &'a str,
}

impl SqliteStore {
    pub fn execution_rules(&self, agent: i64) -> Result<ExecutionRules> {
        let rules: Option<String> = self.db().query_row(
            "SELECT e.rules FROM agents a LEFT JOIN execution_rules e ON e.agent_id=a.id
             WHERE a.id=?1 AND a.deleted=0",
            [agent],
            |r| r.get(0),
        )?;
        match rules {
            None => Ok(ExecutionRules::default()),
            Some(raw) => serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery),
        }
    }

    pub fn set_execution_rules(&self, agent: i64, mut rules: ExecutionRules) -> Result<bool> {
        let revision = rules.revision;
        rules.revision = revision
            .checked_add(1)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        let mut db = self.db();
        let tx = db.transaction()?;
        let saved = tx.execute(
            "INSERT INTO execution_rules(agent_id,rules)
             SELECT a.id,?2 FROM agents a LEFT JOIN execution_rules e ON e.agent_id=a.id
             WHERE a.id=?1 AND a.deleted=0 AND coalesce(json_extract(e.rules,'$.revision'),0)=?3
             ON CONFLICT(agent_id) DO UPDATE SET rules=excluded.rules",
            params![agent, json!(rules), revision],
        )? == 1;
        if saved {
            tx.execute("DELETE FROM command_grants WHERE agent_id=?", [agent])?;
        }
        tx.commit()?;
        Ok(saved)
    }

    pub fn temporary_grant(&self, g: &Grant<'_>) -> Result<Option<String>> {
        // 同一个回合可含多个助手或目录，授权按实际执行者和目录匹配。
        self.db()
            .query_row(
                "SELECT g.scope FROM command_grants g JOIN runs r ON r.id=?1
                 JOIN conversations c ON c.id=r.conversation_id
                 WHERE g.id>c.last_grant_id AND r.status='running' AND g.agent_id=?2 AND g.workspace_id=?3
                   AND g.command=?4 AND g.isolated=?5 AND g.expires_at>unixepoch()
                   AND (g.run_id IS NULL OR g.run_id=r.id)
                   AND (g.conversation_id IS NULL OR g.conversation_id=r.conversation_id)
                 ORDER BY g.expires_at DESC LIMIT 1",
                params![g.run, g.agent, g.workspace, g.command, g.isolated],
                |r| r.get(0),
            )
            .optional()
    }

    pub fn grant_command(
        &self,
        g: &Grant<'_>,
        scope: &str,
        policy_revision: i64,
        rules_revision: i64,
    ) -> Result<()> {
        let lifetime = match scope {
            "task" => 1800,
            "session" => 3600,
            "workspace" => 86400,
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        let db = self.db();
        db.execute(
            "DELETE FROM command_grants WHERE expires_at<=unixepoch()",
            [],
        )?;
        // 审批后的复核与落库之间仍可能撤权。把版本校验和授权写入放在同一语句中。
        // 子助手共用主助手的回合 ID，校验的是实际执行助手的权限。
        let saved = db.execute(
            "INSERT INTO command_grants(workspace_id,agent_id,command,isolated,scope,expires_at,run_id,conversation_id)
             SELECT ?1,?2,?3,?4,?5,unixepoch()+?6,
                CASE WHEN ?5='task' THEN r.id END, CASE WHEN ?5='session' THEN r.conversation_id END
             FROM runs r JOIN agent_tool_settings s ON s.agent_id=?2
             LEFT JOIN execution_rules e ON e.agent_id=s.agent_id
             WHERE r.id=?7 AND r.status='running' AND s.run_command AND s.revision=?8
                AND coalesce(json_extract(e.rules,'$.revision'),0)=?9",
            params![g.workspace, g.agent, g.command, g.isolated, scope, lifetime, g.run,
                policy_revision, rules_revision],
        )?;
        if saved == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub fn grants(&self, agent: i64) -> Result<Vec<Value>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT g.id,g.workspace_id,w.root,g.scope,g.command,g.expires_at,g.isolated
             FROM command_grants g JOIN workspaces w ON w.id=g.workspace_id
             WHERE g.agent_id=? AND g.expires_at>unixepoch() ORDER BY g.id",
        )?;
        stmt.query_map([agent], |r| {
            Ok(json!({
                "id": r.get::<_,i64>(0)?,
                "workspace_id": r.get::<_,i64>(1)?,
                "directory": r.get::<_,String>(2)?,
                "scope": r.get::<_,String>(3)?,
                "command": r.get::<_,String>(4)?,
                "expires_at": r.get::<_,i64>(5)?,
                "isolated": r.get::<_,bool>(6)?,
            }))
        })?
        .collect()
    }

    pub fn revoke_grant(&self, agent: i64, id: i64) -> Result<bool> {
        Ok(self.db().execute(
            "DELETE FROM command_grants WHERE agent_id=? AND id=?",
            [agent, id],
        )? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_mcp::BindingStore;
    use std::path::Path;

    #[test]
    fn migration_keeps_restrictions_but_does_not_promote_project_grants() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        {
            let db = store.db();
            db.execute_batch(
                r#"DROP TRIGGER expire_grants_on_policy_create;
                DROP TABLE command_grants;
                DROP TABLE execution_rules;
                CREATE TABLE command_grants(id INTEGER PRIMARY KEY, project_id INTEGER, agent_id INTEGER);
                CREATE TABLE project_rules(project_id INTEGER, agent_id INTEGER, rules TEXT, revision INTEGER);
                INSERT INTO agents(id,name,model) VALUES(2,'remote','test'),(3,'local','test'),(4,'limited','test');
                INSERT INTO agent_tool_settings(agent_id,revision,memory_update,read_file,write_file,
                    delegate_task,run_command,auto_directory_queries)
                    SELECT id,7,1,1,1,1,1,1 FROM agents;
                INSERT INTO mcp_bindings(agent_id,name,transport,catalog)
                    SELECT id,'demo','stdio','{"tool":{"original":"x","enabled":true,"discovered":true}}'
                    FROM agents;
                INSERT INTO command_grants VALUES(10,1,3);
                INSERT INTO project_rules VALUES
                    (1,1,'{"sandbox":true,"read_file":false,"mcp":false,"child_mcp":true}',4),
                    (2,1,'{"sandbox":false,"read_file":true,"write_file":false,"mcp":true}',9),
                    (1,2,'{"execution":"ssh:target","transfer":["secret"],"child_commands":true}',1),
                    (1,3,'{"allow_commands":["test"],"child_commands":true,"child_mcp":true}',2),
                    (1,4,'{"run_command":false,"memory_update":false,"delegate_task":false}',5);"#,
            )?;
            init(&db)?;
            init(&db)?;
            assert!(!db.table_exists(None, "project_rules")?);
            assert!(!db.column_exists(None, "command_grants", "project_id")?);
            let count: i64 =
                db.query_row("SELECT count(*) FROM command_grants", [], |r| r.get(0))?;
            assert_eq!(count, 0);
        }

        for id in [1, 2] {
            assert_eq!(
                store.execution_rules(id)?,
                ExecutionRules {
                    sandbox: true,
                    revision: 1,
                    ..ExecutionRules::default()
                }
            );
            let policy = store.tool_policy(id)?;
            assert_eq!(policy.revision, 8);
            assert!(!policy.run_command && !policy.auto_directory_queries);
            assert!(policy.memory_update && policy.delegate_task);
            assert_eq!(policy.read_file, id == 2);
            assert_eq!(policy.write_file, id == 2);
            let binding = store.bindings(id)?.remove(0);
            assert_eq!(binding.catalog["tool"].enabled, id == 2);
            assert!(binding.catalog["tool"].discovered);
            assert_eq!(binding.revision, if id == 1 { 2 } else { 1 });
        }
        let local = store.tool_policy(3)?;
        assert_eq!(store.execution_rules(3)?, ExecutionRules::default());
        assert_eq!(local.revision, 7);
        assert!(local.run_command && local.auto_directory_queries);
        let limited = store.tool_policy(4)?;
        assert_eq!(store.execution_rules(4)?, ExecutionRules::default());
        assert!(!limited.run_command && !limited.auto_directory_queries);
        assert!(!limited.memory_update && !limited.delegate_task);
        assert!(limited.read_file && limited.write_file);
        Ok(())
    }

    fn running(store: &SqliteStore, chat: i64, workspace: i64) -> Result<i64> {
        let run = store.create_run(chat, 1, Some(workspace), "test", &json!({}))?;
        store.set_run_status(run, "running", None, &[])?;
        Ok(run)
    }

    #[test]
    fn grants_follow_the_directory_and_respect_task_and_session_boundaries() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?
            .with_default_workspace("/shared".into())?;
        let mut policy = store.tool_policy(1)?;
        policy.run_command = true;
        assert!(store.save_tool_policy(1, &policy)?);
        let workspace = store.available_workspaces(None)?[0].id;
        let chat = store.create(1, None)?.id;
        let g = Grant {
            run: running(&store, chat, workspace)?,
            workspace,
            agent: 1,
            isolated: false,
            command: "build",
        };
        assert!(store.grant_command(&g, "project", 1, 0).is_err());
        let missing = Grant { workspace: -1, ..g };
        assert!(store.grant_command(&missing, "workspace", 1, 0).is_err());
        store.grant_command(&g, "task", 1, 0)?;
        assert_eq!(store.temporary_grant(&g)?.as_deref(), Some("task"));
        let same_chat = Grant {
            run: running(&store, chat, workspace)?,
            ..g
        };
        assert_eq!(store.temporary_grant(&same_chat)?, None);
        store.set_run_status(g.run, "succeeded", None, &[])?;
        assert!(store.grants(1)?.is_empty());
        assert!(store.grant_command(&g, "session", 1, 0).is_err());
        store.grant_command(&same_chat, "session", 1, 0)?;
        store.set_run_status(same_chat.run, "succeeded", None, &[])?;
        let next = Grant {
            run: running(&store, chat, workspace)?,
            ..g
        };
        assert_eq!(store.temporary_grant(&next)?.as_deref(), Some("session"));

        let project = store.create_project("shared", Some("/shared"))?;
        let other = store.attach_workspace(project.id, "/other")?;
        let other_chat = store.create(1, Some(project.id))?.id;
        let shared = Grant {
            run: running(&store, other_chat, workspace)?,
            ..g
        };
        assert_eq!(store.temporary_grant(&shared)?, None);
        store.grant_command(&next, "workspace", 1, 0)?;
        init(&store.db())?;
        assert_eq!(
            store.temporary_grant(&shared)?.as_deref(),
            Some("workspace")
        );
        for mismatch in [
            Grant { agent: 2, ..shared },
            Grant {
                workspace: other,
                ..shared
            },
            Grant {
                isolated: true,
                ..shared
            },
            Grant {
                command: "build --release",
                ..shared
            },
        ] {
            assert_eq!(store.temporary_grant(&mismatch)?, None);
        }
        let grants = store.grants(1)?;
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[1]["directory"], "/shared");
        assert_eq!(grants[1]["workspace_id"], workspace);
        let id = grants[1]["id"].as_i64().unwrap();
        assert!(!store.revoke_grant(2, id)?);
        assert!(store.revoke_grant(1, id)?);
        assert_eq!(store.temporary_grant(&shared)?, None);
        store
            .db()
            .execute("UPDATE command_grants SET expires_at=unixepoch()", [])?;
        assert!(store.grants(1)?.is_empty());
        assert_eq!(store.temporary_grant(&next)?, None);
        Ok(())
    }

    #[test]
    fn only_successful_policy_or_rules_changes_revoke_an_agents_grants() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?
            .with_default_workspace("/shared".into())?;
        let workspace = store.available_workspaces(None)?[0].id;
        let other = store.default_agent(Some("second"))?;
        let mut policy = store.tool_policy(1)?;
        policy.run_command = true;
        assert!(store.save_tool_policy(1, &policy)?);
        assert!(store.save_tool_policy(other, &policy)?);
        let g = Grant {
            run: running(&store, store.create(1, None)?.id, workspace)?,
            agent: 1,
            workspace,
            isolated: true,
            command: "test",
        };
        let child = Grant { agent: other, ..g };
        store.grant_command(&g, "workspace", 1, 0)?;
        store.grant_command(&child, "workspace", 1, 0)?;
        let rules = ExecutionRules {
            sandbox: true,
            ..ExecutionRules::default()
        };
        assert!(store.set_execution_rules(1, rules.clone())?);
        assert!(store.grant_command(&g, "workspace", 1, 0).is_err());
        assert!(store.grant_command(&g, "workspace", 0, 1).is_err());
        assert_eq!(store.temporary_grant(&g)?, None);
        assert_eq!(store.execution_rules(1)?.revision, 1);
        store.grant_command(&g, "workspace", 1, 1)?;
        assert!(!store.set_execution_rules(1, rules)?);
        assert!(!store.save_tool_policy(1, &policy)?);
        assert_eq!(store.temporary_grant(&g)?.as_deref(), Some("workspace"));
        let mut current = store.tool_policy(1)?;
        current.run_command = false;
        assert!(store.save_tool_policy(1, &current)?);
        assert!(store.grant_command(&g, "workspace", 2, 1).is_err());
        assert_eq!(store.temporary_grant(&g)?, None);
        assert_eq!(store.temporary_grant(&child)?.as_deref(), Some("workspace"));
        assert_eq!(store.execution_rules(other)?, ExecutionRules::default());
        Ok(())
    }
}
