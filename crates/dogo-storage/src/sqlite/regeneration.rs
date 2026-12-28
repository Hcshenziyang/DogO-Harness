//! 新会话只接收历史页面筛选过的正文，工具与恢复记录始终留在源会话。
use super::{SqliteStore, conversations::busy};
use crate::conversation::ConversationInfo;
use rusqlite::{Result, params};
use serde_json::{Value, json};

impl SqliteStore {
    /// 把新会话和历史前缀一起提交。中途出错时不留下半份历史。
    pub fn fork_transcript(
        &self,
        source: &ConversationInfo,
        agent: i64,
        prefix: &[Value],
        branch_at: Option<i64>,
        prune_from: Option<i64>,
        title: Option<&str>,
    ) -> Result<Option<ConversationInfo>> {
        let id = {
            let mut db = self.db();
            let tx = db.transaction()?;
            if prune_from.is_some() && busy(&tx, source.id)? {
                return Ok(None);
            }
            let id: i64 = tx.query_row(
                "INSERT INTO conversations (default_agent_id,project_id,last_grant_id)
                 SELECT a.id,c.project_id,coalesce((SELECT max(id) FROM command_grants),0) FROM conversations c JOIN agents a ON a.id=?1 AND a.deleted=0
                 WHERE c.id=?2 AND c.project_id IS ?3 AND c.parent_conversation_id IS NULL RETURNING id",
                params![agent, source.id, source.project_id], |r|r.get(0),
            )?;
            let mut position = 0;
            let mut retained_question = None;
            {
                let mut append = tx.prepare("INSERT INTO messages (conversation_id,position,agent_id,payload) VALUES (?,?,?,?)")?;
                for row in prefix {
                    if !matches!(row["role"].as_str(), Some("user" | "assistant"))
                        || (row["content"] == "" && row.get("images").is_none())
                        || row["steering"] == "unapplied"
                    {
                        continue;
                    }
                    if row["role"] == "user" && row.get("steering").is_none() {
                        retained_question = Some(position);
                        // 父会话去掉工具记录后位置会改变。已保留提问上的支线跟随新主线。
                        if let Some(old) = row["source_position"].as_i64() {
                            tx.execute("UPDATE conversations SET branch_parent_id=?,branch_position=? WHERE branch_parent_id=? AND branch_position=?",
                                params![id,position,source.id,old])?;
                        }
                    }
                    let mut payload =
                        json!({"type":"message","role":row["role"],"content":row["content"]});
                    if let Some(images) = row["images"].as_array() {
                        for image in images {
                            tx.execute("INSERT OR IGNORE INTO conversation_images(conversation_id,digest,body,preview)
                                SELECT ?1,digest,body,preview FROM conversation_images WHERE conversation_id=?2 AND digest=?3",
                                params![id,source.id,image.as_str()])?;
                        }
                        payload["dogo_images"] = row["images"].clone();
                    }
                    if row["steering"] == "applied" {
                        payload["dogo_steer"] = json!(position + 1);
                    }
                    append.execute(params![id, position, row["agent_id"], payload])?;
                    position += 1;
                }
            }
            if let Some(anchor) = branch_at {
                tx.execute("UPDATE conversations SET branch_group=coalesce(branch_group,hex(randomblob(16))) WHERE id=?",[source.id])?;
                tx.execute("UPDATE conversations SET branch_group=(SELECT branch_group FROM conversations WHERE id=?) WHERE id=?",params![source.id,id])?;
                if let Some(start) = prune_from {
                    // 原记录连同运行日志、附件及后缀子分支留在归档中，新主线只接收公开前缀。
                    let question = retained_question.ok_or(rusqlite::Error::InvalidQuery)?;
                    tx.execute("UPDATE conversations SET title=?,pinned=?,branch_parent_id=?,branch_position=?,branch_start=? WHERE id=?",
                        params![source.title,source.pinned,source.branch_parent_id,source.branch_position,source.branch_start,id])?;
                    tx.execute("UPDATE conversations SET title=coalesce(?, '已剪枝 · ' || coalesce(title,'新对话')),archived=1,pinned=0,branch_parent_id=?,branch_position=?,branch_start=? WHERE id=?",
                        params![title,id,question,start,source.id])?;
                } else {
                    tx.execute("UPDATE conversations SET title=?,branch_parent_id=?,branch_position=?,branch_start=? WHERE id=?",
                        params![title,source.id,anchor,position,id])?;
                }
            }
            tx.commit()?;
            id
        };
        self.info(id).map(Some)
    }
}
