use super::SqliteStore;
use crate::{project::Project, workspace::Workspace};
use rusqlite::{Connection, Result, Row, params};
use std::collections::BTreeMap;

// 单空间项目的默认目录。多空间项目需要为任务明确选择目标。
const PROJECTS: &str = "SELECT p.id, p.name, CASE WHEN count(w.id)=1 THEN min(w.root) END
    FROM projects p LEFT JOIN project_workspaces pw ON pw.project_id=p.id
    LEFT JOIN workspaces w ON w.id=pw.workspace_id";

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
            PRIMARY KEY(project_id,workspace_id));",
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
        // 历史会话保持独立；助手曾经授权的文件目录无法推断其项目归属。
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
        Ok(self)
    }

    /// 项目未绑定目录或绑定失效时，绝不回退到普通会话的目录。
    pub fn available_workspaces(&self, project: Option<i64>) -> Result<Vec<Workspace>> {
        match project {
            Some(id) => self.project_workspaces(id),
            None => Ok(self.default_workspace.iter().cloned().collect()),
        }
    }

    pub fn project_workspaces(&self, project: i64) -> Result<Vec<Workspace>> {
        let db = self.db();
        db.query_row("SELECT id FROM projects WHERE id=?1", [project], |_| Ok(()))?;
        db.prepare(
            "SELECT w.id,w.root FROM project_workspaces pw JOIN workspaces w
            ON w.id=pw.workspace_id WHERE pw.project_id=?1 ORDER BY w.id",
        )?
        .query_map([project], |row| {
            Ok(Workspace {
                id: row.get(0)?,
                root: row.get(1)?,
            })
        })?
        .collect()
    }

    pub fn attach_workspace(&self, project: i64, root: &str) -> Result<i64> {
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
