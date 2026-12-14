use super::SqliteStore;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::{Value, json};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS project_notes(
        project_id INTEGER PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
        revision INTEGER NOT NULL, body TEXT NOT NULL, updated TEXT DEFAULT CURRENT_TIMESTAMP);",
    )
}
impl SqliteStore {
    pub(crate) fn notebook(&self, project: i64) -> Result<Value> {
        self.db().query_row("SELECT coalesce(n.body,''),coalesce(n.revision,0) FROM projects p LEFT JOIN project_notes n ON p.id=n.project_id WHERE p.id=?",
            [project],|r|Ok(json!({"body":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?})))
    }
    pub(crate) fn save_notebook(
        &self,
        project: i64,
        revision: i64,
        body: &str,
    ) -> Result<Option<Value>> {
        self.db().query_row("INSERT INTO project_notes(project_id,revision,body)
            SELECT ?1,1,?3 WHERE ?2=0 OR EXISTS(SELECT 1 FROM project_notes WHERE project_id=?1 AND revision=?2)
            ON CONFLICT(project_id) DO UPDATE SET revision=revision+1,body=excluded.body,updated=CURRENT_TIMESTAMP
            WHERE revision=?2 RETURNING body,revision",params![project,revision,body],
            |r|Ok(json!({"body":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?}))).optional()
    }
}
