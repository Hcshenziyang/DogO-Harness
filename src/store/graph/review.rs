//! Only an explicit request_changes decision can trigger an automatic edit.
//! Preserve the draft and invalidate the affected reviews in one transaction.
use super::{Node, Rework, SqliteStore, read, reset_branch};
use crate::agent::Stage;
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde_json::Value;

impl SqliteStore {
    /// A reviewer can compare their own last decision with the revised file.
    /// Keep opinions from parallel reviewers separate and ignore replaced roles.
    pub(crate) fn prior_review(
        &self,
        run: i64,
        number: usize,
        role: &str,
        model: &str,
        task: &str,
    ) -> Result<Option<String>> {
        self.db()
            .query_row(
                "SELECT substr(s.result,1,1200) FROM node_attempts a
             JOIN run_steps owner ON owner.id=a.step_id
             JOIN run_steps s ON s.worker_step=owner.id
             WHERE a.run_id=? AND a.ordinal=? AND s.kind='review' AND s.name='review_changes'
               AND s.detail IN ('approve','request_changes') AND s.result IS NOT NULL
               AND json_extract(owner.detail,'$.temporary')=1
               AND json_extract(owner.detail,'$.agent')=? AND json_extract(owner.detail,'$.model')=?
               AND json_extract(owner.detail,'$.task')=?
             ORDER BY s.id DESC LIMIT 1",
                params![run, number as i64, role, model, task],
                |row| row.get(0),
            )
            .optional()
    }

    pub(crate) fn revision_draft(
        &self,
        run: i64,
        number: usize,
        base: &str,
        previous_base: Option<&str>,
    ) -> Result<Option<(Value, String)>> {
        self.db().query_row(
            "SELECT json_extract(review_draft,'$.changes'),json_extract(review_draft,'$.notes') FROM task_nodes
             WHERE run_id=? AND ordinal=? AND status='waiting' AND json_extract(review_draft,'$.base') IN (?,?)",
            params![run,number as i64,base,previous_base], |row|Ok((row.get(0)?,row.get(1)?))
        ).optional()
    }

    /// Return zero-based indices to reschedule. Only one temporary editor and
    /// its read-only reviewers may repeat. Never replay an external side effect.
    pub(crate) fn retry_reviews(&self, run: i64, remaining: usize) -> Result<Option<Vec<usize>>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let nodes = read(&tx, run)?;
        if nodes.iter().any(|n| n.stop || !matches!(n.status.as_str(),"completed"|"failed"))
            || !nodes.iter().any(|n| n.status=="failed")
            || !tx.query_row(
                "SELECT status='running' AND NOT EXISTS(SELECT 1 FROM run_steps WHERE run_id=?1 AND status='unknown')
                 AND NOT EXISTS(SELECT 1 FROM run_controls WHERE run_id=?1 AND pause=1) FROM runs WHERE id=?1",
                [run], |row|row.get::<_,bool>(0))?
        {
            return Ok(None);
        }
        let plan = nodes.iter().map(|n| n.stage.clone()).collect::<Vec<_>>();
        let edges = Stage::graph(&plan).map_err(|_| rusqlite::Error::InvalidQuery)?;
        for (i, editor) in nodes.iter().enumerate().rev() {
            let Some(check) = &editor.stage.check else {
                continue;
            };
            if editor.status != "completed"
                || editor.attempt > check.review_revisions as i64
                || editor
                    .stage
                    .temporary
                    .as_ref()
                    .is_none_or(|r| r.ask_user || r.commands || r.mcp)
            {
                continue;
            }
            let mut branch = vec![i];
            for (index, deps) in edges.iter().enumerate().skip(i + 1) {
                if deps.iter().any(|d| branch.contains(d)) {
                    branch.push(index);
                }
            }
            // The lead and each reviewer need a read and a verdict. Independent
            // reviewers also have to verify their excerpts before the verdict.
            let evidence_steps = branch[1..]
                .iter()
                .filter(|&&idx| {
                    nodes[idx]
                        .stage
                        .temporary
                        .as_ref()
                        .is_some_and(|r| r.independent_review)
                })
                .count();
            if remaining < 3 + 2 * branch.len() + evidence_steps
                || nodes
                    .iter()
                    .enumerate()
                    .any(|(idx, n)| n.status == "failed" && !branch.contains(&idx))
            {
                continue;
            }
            let isolated: bool = tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM json_each(result,'$.changes') c
                    WHERE json_extract(c.value,'$.path') IS NOT ?3)
                 FROM task_nodes WHERE run_id=?1 AND ordinal=?2",
                params![run, editor.number as i64, check.path],
                |row| row.get(0),
            )?;
            if !isolated {
                continue;
            }
            let Some(feedback) = review_notes(&tx, run, &nodes, &branch[1..])? else {
                continue;
            };
            let request = Rework {
                id: editor.number,
                revision: editor.revision,
                feedback,
            };
            if reset_branch(&tx, run, &request, true)? {
                tx.commit()?;
                return Ok(Some(branch));
            }
        }
        Ok(None)
    }
}

fn review_notes(
    db: &Connection,
    run: i64,
    nodes: &[Node],
    reviewers: &[usize],
) -> Result<Option<String>> {
    let mut notes = Vec::new();
    for &index in reviewers {
        let node = &nodes[index];
        if !node.stage.read_only
            || node
                .stage
                .temporary
                .as_ref()
                .is_none_or(|r| r.context_only || r.ask_user)
        {
            return Ok(None);
        }
        let verdict: Option<String> = db
            .query_row(
                "SELECT s.detail FROM run_steps s JOIN task_nodes n ON n.step_id=s.worker_step
             WHERE n.run_id=? AND n.ordinal=? AND s.kind='review' AND s.name='review_changes'
             ORDER BY s.id DESC LIMIT 1",
                params![run, node.number as i64],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        match (node.status.as_str(), verdict.as_deref()) {
            ("completed", Some("approve")) => (),
            ("failed", Some("request_changes")) => {
                notes.push(node.reason.as_deref().unwrap_or_default())
            }
            _ => return Ok(None),
        }
    }
    if notes.is_empty() {
        return Ok(None);
    }
    let limit = 900 / notes.len();
    let mut feedback = String::new();
    for note in notes {
        feedback.push('\n');
        let count = note.chars().count();
        if count > limit {
            feedback.extend(note.chars().take(limit / 2));
            feedback.push('…');
            feedback.extend(note.chars().skip(count - limit / 2));
        } else {
            feedback.push_str(note);
        }
    }
    Ok(Some(feedback))
}
