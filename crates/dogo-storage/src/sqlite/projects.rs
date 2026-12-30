use super::SqliteStore;
use crate::{project::Project, workspace::Workspace};
use rusqlite::{Connection, Result, Row, params};
use std::collections::BTreeMap;

// 仅有一个目录时沿用它。多目录项目只有显式指定默认值后才自动选择。
const PROJECTS: &str = "SELECT p.id, p.name, coalesce(max(CASE WHEN d.workspace_id=w.id THEN w.root END), CASE WHEN count(w.id)=1 THEN min(w.root) END)
    FROM projects p LEFT JOIN project_workspaces pw ON pw.project_id=p.id
    LEFT JOIN workspaces w ON w.id=pw.workspace_id LEFT JOIN project_defaults d ON d.project_id=p.id";

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS projects (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            priority INTEGER
        );
        CREATE TABLE IF NOT EXISTS workspaces (id INTEGER PRIMARY KEY, root TEXT NOT NULL UNIQUE);
        CREATE TABLE IF NOT EXISTS project_workspaces (
            project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
            workspace_id INTEGER NOT NULL REFERENCES workspaces(id),
            PRIMARY KEY(project_id,workspace_id));
        CREATE TABLE IF NOT EXISTS project_defaults (
            project_id INTEGER PRIMARY KEY,
            workspace_id INTEGER NOT NULL,
            FOREIGN KEY(project_id,workspace_id) REFERENCES project_workspaces(project_id,workspace_id)
            ON DELETE CASCADE);",
    )?;
    let old_root: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name='workspace_root')",
        [],
        |row| row.get(0),
    )?;
    if old_root {
        db.execute_batch(
            "INSERT OR IGNORE INTO workspaces(root)
            SELECT workspace_root FROM projects WHERE workspace_root IS NOT NULL;
            INSERT INTO project_workspaces SELECT p.id,w.id FROM projects p
            JOIN workspaces w ON w.root=p.workspace_root;
            ALTER TABLE projects DROP COLUMN workspace_root;",
        )?;
    }
    let has_priority: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('projects') WHERE name='priority')",
        [],
        |row| row.get(0),
    )?;
    if !has_priority {
        db.execute_batch("ALTER TABLE projects ADD COLUMN priority INTEGER;")?;
    }
    let has_project_id: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'project_id')",
        [],
        |row| row.get(0),
    )?;
    if !has_project_id {
        // 历史会话保持独立；曾经授权的文件目录无法推断其项目归属。
        db.execute_batch(
            "ALTER TABLE conversations ADD COLUMN project_id INTEGER REFERENCES projects(id);",
        )?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS conversations_project_updated
         ON conversations(project_id, updated_at DESC, id DESC);",
    )
}

impl SqliteStore {
    pub fn projects(&self) -> Result<Vec<Project>> {
        self.db()
            .prepare(&format!("{PROJECTS} GROUP BY p.id ORDER BY p.id"))?
            .query_map([], read_project)?
            .collect()
    }

    pub fn project(&self, id: i64) -> Result<Project> {
        self.db().query_row(
            &format!("{PROJECTS} WHERE p.id=?1 GROUP BY p.id"),
            [id],
            read_project,
        )
    }

    // 同一次事务内迁移所有会话。任何一个仍在执行都必须撤回整个删除操作。
    pub fn delete_project(&self, id: i64) -> Result<Option<Vec<i64>>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let chats = tx
            .prepare("SELECT id FROM conversations WHERE project_id=?")?
            .query_map([id], |r| r.get::<_, i64>(0))?
            .collect::<Result<Vec<_>>>()?;
        for &chat in &chats {
            if !super::conversations::rebind_chat(&tx, chat, None)? {
                return Ok(None);
            }
        }
        tx.query_row("DELETE FROM projects WHERE id=? RETURNING id", [id], |_| {
            Ok(())
        })?;
        tx.commit()?;
        Ok(Some(chats))
    }

    pub fn rename_project(&self, id: i64, name: &str) -> Result<Project> {
        let db = self.db();
        db.query_row(
            "UPDATE projects SET name=?2 WHERE id=?1 RETURNING id",
            params![id, name],
            |_| Ok(()),
        )?;
        db.query_row(
            &format!("{PROJECTS} WHERE p.id=?1 GROUP BY p.id"),
            [id],
            read_project,
        )
    }

    pub fn set_project_priority(&self, project: i64, priority: u8) -> Result<()> {
        self.db().query_row(
            "UPDATE projects SET priority=?2 WHERE id=?1 RETURNING id",
            params![project, priority],
            |_| Ok(()),
        )
    }

    pub fn project_priorities(&self) -> Result<BTreeMap<i64, u8>> {
        self.db()
            .prepare("SELECT id,priority FROM projects WHERE priority IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect()
    }

    pub fn create_project(&self, name: &str, workspace_root: Option<&str>) -> Result<Project> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("INSERT INTO projects(name) VALUES (?1)", [name])?;
        let id = tx.last_insert_rowid();
        if let Some(root) = workspace_root {
            tx.execute("INSERT OR IGNORE INTO workspaces(root) VALUES (?1)", [root])?;
            tx.execute(
                "INSERT INTO project_workspaces SELECT ?1,id FROM workspaces WHERE root=?2",
                params![id, root],
            )?;
        }
        let project = tx.query_row(
            &format!("{PROJECTS} WHERE p.id=?1 GROUP BY p.id"),
            [id],
            read_project,
        )?;
        tx.commit()?;
        Ok(project)
    }
}

fn read_project(row: &Row<'_>) -> Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        workspace_root: row.get(2)?,
    })
}

impl SqliteStore {
    /// 默认目录有稳定的工作区 ID，独立会话无需创建隐藏项目，也不改变会话归属。
    pub fn with_default_workspace(mut self, root: String) -> Result<Self> {
        let id = {
            let db = self.db();
            db.execute(
                "INSERT OR IGNORE INTO workspaces(root) VALUES (?1)",
                [&root],
            )?;
            db.query_row("SELECT id FROM workspaces WHERE root=?1", [&root], |r| {
                r.get(0)
            })?
        };
        self.default_workspace = Some(Workspace { id, root });
        self.pending_home = Default::default();
        Ok(self)
    }

    /// 先登记普通会话的稳定路径和 ID，不因 macOS 的目录授权阻塞服务启动。
    pub fn with_documents_workspace(
        self,
        home: &std::path::Path,
    ) -> std::result::Result<Self, Box<dyn std::error::Error>> {
        let home = home.canonicalize()?;
        let root = home
            .join("Documents/DogO")
            .into_os_string()
            .into_string()
            .map_err(|_| "默认工作目录路径需要使用 UTF-8")?;
        let store = self.with_default_workspace(root)?;
        *store.pending_home.lock().unwrap() = Some(home);
        Ok(store)
    }

    /// 普通会话执行和自动计划校验共用。准备失败仍可重试，成功后不重建被移走的目录。
    pub fn prepare_default_workspace(&self) -> std::io::Result<()> {
        let mut pending = self.pending_home.lock().unwrap();
        if let Some(home) = pending.as_deref() {
            crate::workspace::prepare_documents_workspace(home)?;
            *pending = None;
        }
        Ok(())
    }

    /// 项目未绑定目录或绑定失效时，绝不回退到普通会话的目录。
    pub fn available_workspaces(&self, project: Option<i64>) -> Result<Vec<Workspace>> {
        match project {
            Some(id) => self.project_workspaces(id),
            None => Ok(self.default_workspace.iter().cloned().collect()),
        }
    }

    pub fn project_workspaces(&self, project: i64) -> Result<Vec<Workspace>> {
        Ok(self.project_workspace_choices(project)?.0)
    }

    pub fn project_workspace_choices(&self, project: i64) -> Result<(Vec<Workspace>, Option<i64>)> {
        let db = self.db();
        let default: Option<i64> = db.query_row("SELECT d.workspace_id FROM projects p LEFT JOIN project_defaults d ON p.id=d.project_id WHERE p.id=?1", [project], |row| row.get(0))?;
        let spaces = db
            .prepare(
                "SELECT w.id,w.root FROM project_workspaces pw JOIN workspaces w
            ON w.id=pw.workspace_id WHERE pw.project_id=?1 ORDER BY w.id",
            )?
            .query_map([project], |row| {
                Ok(Workspace {
                    id: row.get(0)?,
                    root: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>>>()?;
        let selected = match spaces.as_slice() {
            [only] => Some(only.id),
            _ => default.filter(|id| spaces.iter().any(|space| space.id == *id)),
        };
        Ok((spaces, selected))
    }

    pub fn attach_workspace(&self, project: i64, root: &str) -> Result<i64> {
        self.link_workspace(project, root, false)
    }

    pub fn set_default_workspace(&self, project: i64, root: &str) -> Result<i64> {
        self.link_workspace(project, root, true)
    }

    fn link_workspace(&self, project: i64, root: &str, make_default: bool) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.query_row("SELECT id FROM projects WHERE id=?1", [project], |_| Ok(()))?;
        tx.execute("INSERT OR IGNORE INTO workspaces(root) VALUES (?1)", [root])?;
        let id: i64 = tx.query_row("SELECT id FROM workspaces WHERE root=?1", [root], |row| {
            row.get(0)
        })?;
        tx.execute(
            "INSERT OR IGNORE INTO project_workspaces VALUES (?1,?2)",
            [project, id],
        )?;
        if make_default {
            tx.execute(
                "INSERT INTO project_defaults(project_id,workspace_id) VALUES(?1,?2)
                ON CONFLICT(project_id) DO UPDATE SET workspace_id=excluded.workspace_id",
                params![project, id],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn detach_workspace(&self, project: i64, workspace: i64) -> Result<bool> {
        Ok(self.db().execute(
            "DELETE FROM project_workspaces WHERE project_id=?1 AND workspace_id=?2",
            [project, workspace],
        )? > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_default_is_project_local_and_detaches_with_the_link() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let first = store.create_project("first", Some("/shared"))?.id;
        let second = store.create_project("second", Some("/shared"))?.id;
        let chat = store.create(crate::agent::DEFAULT_AGENT_ID, Some(first))?;
        let shared = store.project_workspaces(first)?[0].id;
        let new = store.set_default_workspace(first, "/new")?;
        let renamed = store.rename_project(first, "renamed")?;
        assert_eq!(renamed.name, "renamed");
        assert_eq!(renamed.workspace_root.as_deref(), Some("/new"));
        assert_eq!(store.info(chat.id)?.project_id, Some(first));
        assert_eq!(store.project_workspace_choices(second)?.1, Some(shared));
        let (spaces, default) = store.project_workspace_choices(first)?;
        assert_eq!(default, Some(new));
        assert!(spaces.iter().any(|s| s.id == shared));
        assert!(store.detach_workspace(first, new)?);
        assert_eq!(store.project_workspace_choices(first)?.1, Some(shared));
        store.attach_workspace(first, "/new")?;
        assert_eq!(store.project_workspace_choices(first)?.1, None);
        assert!(store.project(first)?.workspace_root.is_none());
        Ok(())
    }

    #[test]
    fn deletion_rebinds_all_histories_or_none() -> Result<()> {
        use crate::agent::DEFAULT_AGENT_ID;
        use serde_json::json;
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let project = store.create_project("first", None)?.id;
        let workspace = store.set_default_workspace(project, "/source")?;
        let first = store.create(DEFAULT_AGENT_ID, Some(project))?.id;
        store.db().execute(
            "INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(?,1,0,?)",
            params![first, json!({"role":"user","content":"history"})],
        )?;
        let second = store.create(DEFAULT_AGENT_ID, Some(project))?.id;
        let run = store.create_run(
            second,
            DEFAULT_AGENT_ID,
            Some(workspace),
            "input",
            &json!({}),
        )?;
        assert!(store.delete_project(project)?.is_none());
        assert_eq!(store.info(first)?.project_id, Some(project));
        store
            .db()
            .execute("UPDATE runs SET status='cancelled' WHERE id=?", [run])?;
        assert_eq!(store.delete_project(project)?.unwrap().len(), 2);
        for id in [first, second] {
            assert_eq!(store.info(id)?.project_id, None);
        }
        assert_eq!(store.read_messages(first)?.0.len(), 1);
        assert!(store.projects()?.is_empty());
        assert!(store.resume_payload(second, run)?.is_none());
        assert!(matches!(
            store.delete_project(project),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        Ok(())
    }

    #[test]
    fn priorities_are_stored_only_for_configured_projects() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let first = store.create_project("first", None)?.id;
        let second = store.create_project("second", None)?.id;
        assert!(store.project_priorities()?.is_empty());
        store.set_project_priority(first, 3)?;
        assert_eq!(store.project_priorities()?, BTreeMap::from([(first, 3)]));
        store.set_project_priority(second, 5)?;
        store.set_project_priority(first, 0)?;
        assert_eq!(
            store.project_priorities()?,
            BTreeMap::from([(first, 0), (second, 5)])
        );
        Ok(())
    }

    #[test]
    fn existing_projects_share_storage_and_keep_their_conversations() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE projects(id INTEGER PRIMARY KEY, name TEXT, workspace_root TEXT);
            INSERT INTO projects VALUES(1,'first','/a'),(2,'second','/a'),(3,'chat',NULL);
            CREATE TABLE conversations(id INTEGER PRIMARY KEY, project_id INTEGER, updated_at TEXT);
            INSERT INTO conversations VALUES(10,2,'today');",
        )?;
        init(&db)?;
        init(&db)?;
        let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
        assert_eq!(count("SELECT count(*) FROM workspaces")?, 1);
        assert_eq!(count("SELECT count(*) FROM project_workspaces")?, 2);
        assert_eq!(
            count("SELECT count(*) FROM pragma_table_info('projects') WHERE name='priority'")?,
            1
        );
        assert_eq!(
            count("SELECT project_id FROM conversations WHERE id=10")?,
            2
        );
        db.execute("DELETE FROM project_workspaces WHERE project_id=1", [])?;
        let project = db.query_row(
            &format!("{PROJECTS} WHERE p.id=2 GROUP BY p.id"),
            [],
            read_project,
        )?;
        assert_eq!(project.workspace_root.as_deref(), Some("/a"));
        Ok(())
    }
}
