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
        let db = self.db();
        let mut note=db.query_row("SELECT coalesce(n.body,''),coalesce(n.revision,0) FROM projects p LEFT JOIN project_notes n ON p.id=n.project_id WHERE p.id=?",
            [project],|r|Ok(json!({"body":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?})))?;
        let old = note["body"].as_str().unwrap();
        let body = self.index_text(&format!("projects/{project}/NOTES.md"), old, 16384)?;
        if old != body {
            note=db.query_row("INSERT INTO project_notes(project_id,revision,body) VALUES(?1,1,?2)
                ON CONFLICT(project_id) DO UPDATE SET revision=revision+1,body=excluded.body,updated=CURRENT_TIMESTAMP RETURNING body,revision",
                params![project,body], |r|Ok(json!({"body":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?})))?;
        }
        Ok(note)
    }
    pub(crate) fn save_notebook(
        &self,
        project: i64,
        revision: i64,
        body: &str,
    ) -> Result<Option<Value>> {
        let note = self.notebook(project)?;
        if note["revision"] != revision {
            return Ok(None);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        let updated=tx.query_row("INSERT INTO project_notes(project_id,revision,body)
            SELECT ?1,1,?3 WHERE ?2=0 OR EXISTS(SELECT 1 FROM project_notes WHERE project_id=?1 AND revision=?2)
            ON CONFLICT(project_id) DO UPDATE SET revision=revision+1,body=excluded.body,updated=CURRENT_TIMESTAMP
            WHERE revision=?2 RETURNING body,revision",params![project,revision,body],
            |r|Ok(json!({"body":r.get::<_,String>(0)?,"revision":r.get::<_,i64>(1)?}))).optional()?;
        if updated.is_some() {
            self.commit_documents(
                tx,
                &[super::documents::edit(
                    format!("projects/{project}/NOTES.md"),
                    note["body"].as_str().unwrap(),
                    body,
                )],
            )?;
        }
        Ok(updated)
    }
}
