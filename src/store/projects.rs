use super::SqliteStore;
use crate::project::Project;
use rusqlite::{Connection, Result, Row, params};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS projects (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            workspace_root TEXT
        );",
    )?;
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
    pub(crate) fn projects(&self) -> Result<Vec<Project>> {
        self.db()
            .prepare("SELECT id, name, workspace_root FROM projects ORDER BY id")?
            .query_map([], read_project)?
            .collect()
    }

    pub(crate) fn project(&self, id: i64) -> Result<Project> {
        self.db().query_row(
            "SELECT id, name, workspace_root FROM projects WHERE id = ?1",
            [id],
            read_project,
        )
    }

    pub(crate) fn create_project(
        &self,
        name: &str,
        workspace_root: Option<&str>,
    ) -> Result<Project> {
        self.db().query_row(
            "INSERT INTO projects (name, workspace_root) VALUES (?1, ?2)
             RETURNING id, name, workspace_root",
            params![name, workspace_root],
            read_project,
        )
    }
}

fn read_project(row: &Row<'_>) -> Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        workspace_root: row.get(2)?,
    })
}
