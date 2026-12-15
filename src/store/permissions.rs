use super::SqliteStore;
use crate::tools::ToolPolicy;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::{Deserialize, Serialize};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS project_rules(
      project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
      agent_id INTEGER NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
      rules TEXT NOT NULL, revision INTEGER NOT NULL, PRIMARY KEY(project_id,agent_id));
      UPDATE project_rules SET rules=json_remove(rules, '$.echo')
        WHERE json_type(rules, '$.echo') IS NOT NULL;
      CREATE TABLE IF NOT EXISTS command_grants(
       id INTEGER PRIMARY KEY AUTOINCREMENT, project_id INTEGER NOT NULL, workspace_id INTEGER NOT NULL,
       agent_id INTEGER NOT NULL REFERENCES agents(id) ON DELETE CASCADE, command TEXT NOT NULL,
       run_id INTEGER REFERENCES runs(id) ON DELETE CASCADE, conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE,
       expires_at INTEGER NOT NULL, isolated INTEGER NOT NULL, scope TEXT NOT NULL,
       FOREIGN KEY(project_id,workspace_id) REFERENCES project_workspaces(project_id,workspace_id) ON DELETE CASCADE);
      CREATE INDEX IF NOT EXISTS grant_by_scope ON command_grants(project_id,agent_id,workspace_id);
      CREATE TRIGGER IF NOT EXISTS expire_grants_on_policy_change AFTER UPDATE ON agent_tool_settings
       BEGIN DELETE FROM command_grants WHERE agent_id=NEW.agent_id; END;
      CREATE TRIGGER IF NOT EXISTS expire_grants_after_run AFTER UPDATE OF status ON runs
        WHEN NEW.status IN ('succeeded','failed','cancelled','interrupted')
        BEGIN DELETE FROM command_grants WHERE run_id=NEW.id; END;")
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ProjectRules {
    pub revision: i64,
    pub read_file: bool,
    pub write_file: bool,
    pub memory_update: bool,
    pub delegate_task: bool,
    pub run_command: bool,
    pub mcp: bool,
    pub sandbox: bool,
    pub allow_commands: Vec<String>,
    pub execution: String,
    pub transfer: Vec<String>,
    pub child_commands: bool,
    pub child_mcp: bool,
}
impl Default for ProjectRules {
    fn default() -> Self {
        Self {
            revision: 0,
            read_file: true,
            write_file: true,
            memory_update: true,
            delegate_task: true,
            run_command: true,
            mcp: true,
            sandbox: false,
            allow_commands: vec![],
            execution: String::new(),
            transfer: vec![],
            child_commands: false,
            child_mcp: false,
        }
    }
}

pub(crate) struct Grant<'a> {
    pub run: i64,
    pub agent: i64,
    pub project: i64,
    pub workspace: i64,
    pub isolated: bool,
    pub command: &'a str,
}

impl SqliteStore {
    pub(crate) fn project_rules(&self, agent: i64, project: Option<i64>) -> Result<ProjectRules> {
        let Some(pid) = project else {
            return Ok(ProjectRules::default());
        };
        let rules: Option<String> = self
            .db()
            .query_row(
                "SELECT rules FROM project_rules WHERE project_id=? AND agent_id=?",
                params![pid, agent],
                |r| r.get(0),
            )
            .optional()?;
        match rules {
            None => Ok(ProjectRules::default()),
            Some(raw) => serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery),
        }
    }

    pub(crate) fn effective_tools(&self, agent: i64, project: Option<i64>) -> Result<ToolPolicy> {
        let mut tools = self.tool_policy(agent)?;
        let rules = self.project_rules(agent, project)?;
        tools.read_file &= rules.read_file;
        tools.write_file &= rules.write_file;
        tools.run_command &= rules.run_command;
        tools.auto_directory_queries &= tools.run_command;
        tools.delegate_task &= rules.delegate_task;
        tools.memory_update &= rules.memory_update;
        Ok(tools)
    }

    pub(crate) fn set_rules(
        &self,
        agent: i64,
        project: i64,
        mut rules: ProjectRules,
    ) -> Result<bool> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let revision = rules.revision;
        rules.revision = revision
            .checked_add(1)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        let n=tx.execute("INSERT INTO project_rules(project_id,agent_id,rules,revision)
            SELECT ?1,?2,?3,?4 WHERE coalesce((SELECT revision FROM project_rules WHERE project_id=?1 AND agent_id=?2),0)=?5
            ON CONFLICT(project_id,agent_id) DO UPDATE SET rules=excluded.rules,revision=excluded.revision",
            params![project,agent,serde_json::json!(rules),rules.revision,revision])?;
        if n == 1 {
            tx.execute(
                "DELETE FROM command_grants WHERE project_id=? AND agent_id=?",
                params![project, agent],
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    pub(crate) fn temporary_grant(&self, g: &Grant<'_>) -> Result<Option<String>> {
        self.db().query_row("SELECT scope FROM command_grants WHERE project_id=?1 AND workspace_id=?2 AND agent_id=?3 AND command=?4
          AND isolated=?5 AND expires_at>unixepoch()
          AND (run_id IS NULL OR run_id=?6) AND (conversation_id IS NULL OR conversation_id=(SELECT conversation_id FROM runs WHERE id=?6))
          ORDER BY expires_at DESC LIMIT 1",
          params![g.project,g.workspace,g.agent,g.command,g.isolated,g.run],|r|r.get(0)).optional()
    }
    pub(crate) fn grant_command(&self, g: &Grant<'_>, scope: &str) -> Result<()> {
        let lifetime = match scope {
            "task" => 1800,
            "session" => 3600,
            "project" => 86400,
            _ => return Err(rusqlite::Error::InvalidQuery),
        };
        let db = self.db();
        db.execute(
            "DELETE FROM command_grants WHERE expires_at<=unixepoch()",
            [],
        )?;
        db.execute("INSERT INTO command_grants(project_id,workspace_id,agent_id,command,isolated,scope,expires_at,run_id,conversation_id)
           SELECT ?1,?2,?3,?4,?5,?6,unixepoch()+?7,CASE WHEN ?6='task' THEN id END,CASE WHEN ?6='session' THEN conversation_id END
           FROM runs WHERE id=?8 AND status='running'",
            params![g.project,g.workspace,g.agent,g.command,g.isolated,scope,lifetime,g.run])?;
        Ok(())
    }
    pub(crate) fn grants(&self, project: i64, agent: i64) -> Result<Vec<serde_json::Value>> {
        let db = self.db();
        let mut stmt=db.prepare("SELECT id,workspace_id,scope,command,expires_at,isolated FROM command_grants WHERE project_id=? AND agent_id=? AND expires_at>unixepoch() ORDER BY id")?;
        stmt.query_map(params![project,agent],|r|Ok(serde_json::json!({
            "id":r.get::<_,i64>(0)?,"workspace_id":r.get::<_,i64>(1)?,"scope":r.get::<_,String>(2)?,
            "command":r.get::<_,String>(3)?,"expires_at":r.get::<_,i64>(4)?,"isolated":r.get::<_,bool>(5)?
        })))?.collect()
    }
    pub(crate) fn revoke_grant(&self, project: i64, agent: i64, id: i64) -> Result<bool> {
        Ok(self.db().execute(
            "DELETE FROM command_grants WHERE project_id=? AND agent_id=? AND id=?",
            params![project, agent, id],
        )? == 1)
    }
}
