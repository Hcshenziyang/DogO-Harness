//! 执行配置约束整个任务。临时授权还绑定实际工作目录、完整命令和隔离方式。
use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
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
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExecutionRules {
    pub revision: i64,
    pub sandbox: bool,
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
            "SELECT e.rules
             FROM agents a LEFT JOIN execution_rules e ON e.agent_id=a.id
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
        // 同一目录上可有不同作用域的授权，复核时必须仍绑定当前任务。
        self.db()
            .query_row(
                "SELECT g.scope FROM command_grants g JOIN runs r ON r.id=?1
                 JOIN conversations c ON c.id=r.conversation_id
                 WHERE g.id>c.last_grant_id AND r.status='running' AND NOT r.detached
                   AND r.agent_id=?2 AND r.workspace_id=?3 AND g.agent_id=r.agent_id AND g.workspace_id=r.workspace_id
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
        let saved = db.execute(
            "INSERT INTO command_grants(workspace_id,agent_id,command,isolated,scope,expires_at,run_id,conversation_id)
             SELECT ?1,?2,?3,?4,?5,unixepoch()+?6,
                CASE WHEN ?5='task' THEN r.id END, CASE WHEN ?5='session' THEN r.conversation_id END
             FROM runs r JOIN agent_tool_settings s ON s.agent_id=?2
             LEFT JOIN execution_rules e ON e.agent_id=s.agent_id
             WHERE r.id=?7 AND r.status='running' AND NOT r.detached AND r.agent_id=?2 AND r.workspace_id=?1
                AND s.run_command AND s.revision=?8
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
    use std::path::Path;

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
        assert!(
            store
                .grant_command(
                    &Grant {
                        workspace: other,
                        ..next
                    },
                    "workspace",
                    1,
                    0
                )
                .is_err()
        );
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
        let mut policy = store.tool_policy(1)?;
        policy.run_command = true;
        assert!(store.save_tool_policy(1, &policy)?);
        let g = Grant {
            run: running(&store, store.create(1, None)?.id, workspace)?,
            agent: 1,
            workspace,
            isolated: true,
            command: "test",
        };
        store.grant_command(&g, "workspace", 1, 0)?;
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
        Ok(())
    }
}
