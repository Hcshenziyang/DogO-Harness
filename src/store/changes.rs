use super::SqliteStore;
use crate::tools::{Delta, RunCancellation, apply_workspaces};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Serialize)]
struct Hunk {
    id: usize,
    old_line: usize,
    new_line: usize,
    before: String,
    after: String,
    #[serde(skip)]
    range: std::ops::Range<usize>,
}

// Line-oriented LCS bounded by a fixed cell budget. Large files retain the
// complete replacement with exact line endings rather than truncating a patch.
fn hunks(before: Option<&str>, after: Option<&str>) -> Vec<Hunk> {
    let a = before.unwrap_or_default();
    let b = after.unwrap_or_default();
    let mut changes = Vec::new();
    let mut push = |l: usize, r: usize, start: usize, old: &str, new: &str| {
        changes.push(Hunk {
            id: changes.len(),
            old_line: l + 1,
            new_line: r + 1,
            before: old.into(),
            after: new.into(),
            range: start..start + old.len(),
        });
    };
    if before == after {
        return vec![];
    }
    if before.is_none() || after.is_none() {
        push(0, 0, 0, a, b);
        return changes;
    }
    let x: Vec<_> = a.split_inclusive('\n').collect();
    let y: Vec<_> = b.split_inclusive('\n').collect();
    let prefix = x.iter().zip(&y).take_while(|(a, b)| a == b).count();
    let suffix = x[prefix..]
        .iter()
        .rev()
        .zip(y[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut offset = x[..prefix].iter().map(|s| s.len()).sum::<usize>();
    let x = &x[prefix..x.len() - suffix];
    let y = &y[prefix..y.len() - suffix];
    let width = y.len() + 1;
    let size = (x.len() + 1).saturating_mul(width);
    if size > 2_000_000 || x.is_empty() || y.is_empty() {
        push(prefix, prefix, offset, &x.concat(), &y.concat());
        return changes;
    }
    let at = |i: usize, j: usize| i * width + j;
    let mut dp = vec![0u32; size];
    for i in (0..x.len()).rev() {
        for j in (0..y.len()).rev() {
            dp[at(i, j)] = if x[i] == y[j] {
                1 + dp[at(i + 1, j + 1)]
            } else {
                dp[at(i + 1, j)].max(dp[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < x.len() || j < y.len() {
        if i < x.len() && j < y.len() && x[i] == y[j] {
            offset += x[i].len();
            i += 1;
            j += 1;
            continue;
        }
        let (l, r) = (i, j);
        while i < x.len() || j < y.len() {
            if i < x.len() && j < y.len() && x[i] == y[j] {
                break;
            }
            if j == y.len() || i < x.len() && dp[at(i + 1, j)] >= dp[at(i, j + 1)] {
                i += 1
            } else {
                j += 1
            }
        }
        let old = x[l..i].concat();
        push(prefix + l, prefix + r, offset, &old, &y[r..j].concat());
        offset += old.len();
    }
    changes
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pick {
    id: i64,
    revision: i64,
    keep: BTreeSet<usize>,
}

struct Version {
    id: i64,
    revision: i64,
    path: String,
    before: Option<String>,
    after: Option<String>,
    current: Option<String>,
    selected: Option<BTreeSet<usize>>,
}

impl Version {
    fn diff(&self) -> Vec<Hunk> {
        hunks(self.before.as_deref(), self.after.as_deref())
    }
    fn render(&self, keep: &BTreeSet<usize>) -> Result<Option<String>, String> {
        let edits = self.diff();
        if keep.iter().any(|&i| i >= edits.len()) {
            return Err("无效变更段".into());
        }
        if keep.is_empty() {
            return Ok(self.before.clone());
        }
        if keep.len() == edits.len() {
            return Ok(self.after.clone());
        }
        let mut body = self.before.clone().ok_or("新文件需要整份选择")?;
        for edit in edits.iter().rev().filter(|e| keep.contains(&e.id)) {
            body.replace_range(edit.range.clone(), &edit.after);
        }
        Ok(Some(body))
    }
}

impl SqliteStore {
    fn file_version(&self, chat: i64, run: i64, id: i64) -> rusqlite::Result<Version> {
        self.db().query_row(
            "SELECT f.id,f.revision,f.path,f.before,f.after,f.current_body,f.selection
            FROM file_changes f JOIN runs r ON r.id=f.run_id
            WHERE r.conversation_id=?1 AND r.id=?2 AND f.id=?3",
            params![chat, run, id],
            |r| {
                let selected: Option<String> = r.get(6)?;
                Ok(Version {
                    id: r.get(0)?,
                    revision: r.get(1)?,
                    path: r.get(2)?,
                    before: r.get(3)?,
                    after: r.get(4)?,
                    current: r.get(5)?,
                    selected: selected
                        .map(|s| {
                            serde_json::from_str(&s).map_err(|_| rusqlite::Error::InvalidQuery)
                        })
                        .transpose()?,
                })
            },
        )
    }

    pub(crate) fn changes(&self, chat: i64, run: i64, id: Option<i64>) -> rusqlite::Result<Value> {
        if let Some(id) = id {
            let file = self.file_version(chat, run, id)?;
            let edits = file.diff();
            let selected = file.selected.unwrap_or_else(|| (0..edits.len()).collect());
            return Ok(
                json!({"id":file.id,"path":file.path,"revision":file.revision,"hunks":edits,
                "keep":selected,"before":file.before,"after":file.after}),
            );
        }
        let db = self.db();
        let mut q=db.prepare("SELECT f.id,f.revision,f.path,f.origin,f.current_body IS f.before,f.current_body IS f.after
            FROM file_changes f JOIN runs r ON r.id=f.run_id WHERE r.conversation_id=?1 AND r.id=?2 ORDER BY f.path")?;
        let rows=q.query_map(params![chat,run],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"revision":r.get::<_,i64>(1)?,"path":r.get::<_,String>(2)?,
            "origin":r.get::<_,String>(3)?,"original":r.get::<_,bool>(4)?,"applied":r.get::<_,bool>(5)?
        })))?.collect::<rusqlite::Result<Vec<Value>>>()?;
        Ok(json!({"changes":rows}))
    }

    pub(crate) fn select_changes(
        &self,
        chat: i64,
        run: i64,
        picks: &[Pick],
    ) -> Result<usize, String> {
        if picks.is_empty() {
            return Err("请选择变更".into());
        }
        let binding = || -> rusqlite::Result<Option<(String, i64, i64)>> {
            self.db().query_row("SELECT w.root,r.agent_id,c.project_id FROM runs r JOIN conversations c ON c.id=r.conversation_id
              JOIN project_workspaces pw ON pw.project_id=c.project_id AND pw.workspace_id=r.workspace_id
              JOIN workspaces w ON w.id=pw.workspace_id WHERE r.id=?1 AND r.conversation_id=?2
              AND r.status IN ('succeeded','failed','cancelled','interrupted')
              AND NOT EXISTS(SELECT 1 FROM runs a WHERE a.workspace_id=r.workspace_id AND a.status IN ('running','queued','stopping'))",
              params![run,chat],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()
        };
        let bound = binding()
            .map_err(|e| e.to_string())?
            .ok_or("目录已解除关联或仍有任务在运行")?;
        let workspaces = self
            .project_workspaces(bound.2)
            .map_err(|e| e.to_string())?;
        let mut locations = vec![];
        let mut edits = Vec::new();
        for pick in picks {
            let file = self
                .file_version(chat, run, pick.id)
                .map_err(|_| "变更不存在")?;
            if file.revision != pick.revision {
                return Err("变更已更新，请重新查看".into());
            }
            let after = file.render(&pick.keep)?;
            let mut path = file.path.as_str();
            let mut root = &bound.0;
            if let Some(rest) = path.strip_prefix("/workspace/") {
                let (key, relative) = rest.split_once('/').ok_or("无效的跨仓库路径")?;
                root = &workspaces
                    .iter()
                    .find(|w| w.id.to_string() == key)
                    .ok_or("目录已解绑")?
                    .root;
                path = relative;
            }
            locations.push(root.as_str());
            edits.push(Delta {
                path: path.to_owned(),
                before: file.current,
                after,
            });
        }
        let entries = locations
            .iter()
            .copied()
            .zip(edits.iter())
            .collect::<Vec<_>>();
        apply_workspaces(
            &entries,
            &RunCancellation::default(),
            || {
                let current = self
                    .project_workspaces(bound.2)
                    .map_err(|e| e.to_string())?;
                for root in &locations {
                    if !current.iter().any(|w| w.root == *root) {
                        return Err("目录已解绑".into());
                    }
                    let busy:bool=self.db().query_row("SELECT EXISTS(SELECT 1 FROM runs r JOIN workspaces w ON w.id=r.workspace_id WHERE w.root=? AND r.status IN ('running','queued','stopping'))",[root],|r|r.get(0)).map_err(|e|e.to_string())?;
                    if busy {
                        return Err("相关仓库仍有任务进行中".into());
                    }
                }
                if binding().map_err(|e| e.to_string())?.as_ref() != Some(&bound) {
                    return Err("目录或执行状态已变化".into());
                }
                let policy = self
                    .effective_tools(bound.1, Some(bound.2))
                    .map_err(|e| e.to_string())?;
                if !policy.read_file || !policy.write_file {
                    return Err("项目读写权限已变更".into());
                }
                Ok(())
            },
            || {
                let mut db = self.db();
                let tx = db.transaction().map_err(|e| e.to_string())?;
                for (pick, edit) in picks.iter().zip(&edits) {
                    if tx.execute("UPDATE file_changes SET revision=revision+1,selection=?1,current_body=?2 WHERE id=?3 AND revision=?4 AND run_id=?5",
                   params![json!(pick.keep),edit.after,pick.id,pick.revision,run]).map_err(|e|e.to_string())?!=1{return Err("变更已更新".into())}
                }
                tx.execute(
                    "INSERT INTO run_steps(run_id,agent_id,kind,name,status,result)
              VALUES(?1,?2,'user','select_changes','completed',?3)",
                    params![
                        run,
                        bound.1,
                        format!("人工选择了 {} 个文件的变更", edits.len())
                    ],
                )
                .map_err(|e| e.to_string())?;
                tx.commit().map_err(|e| e.to_string())?;
                Ok(edits.len())
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_selection_preserves_unicode_crlf_and_endings() {
        let v = Version {
            id: 1,
            revision: 1,
            path: "sample".into(),
            before: Some("一\r\nx\r\n三".into()),
            after: Some("二\r\nx\r\n四\n".into()),
            current: None,
            selected: None,
        };
        assert_eq!(v.diff().len(), 2);
        assert_eq!(
            v.render(&BTreeSet::from([1])).unwrap().unwrap(),
            "一\r\nx\r\n四\n"
        );
        assert_eq!(
            v.render(&BTreeSet::from([0])).unwrap().unwrap(),
            "二\r\nx\r\n三"
        );
        assert!(v.render(&BTreeSet::from([2])).is_err());
        assert_eq!(hunks(None, Some("")).len(), 1);
    }
}
