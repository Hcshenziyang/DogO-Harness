//! 新会话只接收历史页面筛选过的正文，工具与恢复记录始终留在源会话。
use super::SqliteStore;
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
        branch: bool,
    ) -> Result<ConversationInfo> {
        let id = {
            let mut db = self.db();
            let tx = db.transaction()?;
            let id: i64 = tx.query_row(
                "INSERT INTO conversations (default_agent_id,project_id,last_grant_id)
                 SELECT a.id,c.project_id,coalesce((SELECT max(id) FROM command_grants),0) FROM conversations c JOIN agents a ON a.id=?1 AND a.deleted=0
                 WHERE c.id=?2 AND c.project_id IS ?3 AND c.parent_conversation_id IS NULL RETURNING id",
                params![agent, source.id, source.project_id], |r|r.get(0),
            )?;
            {
                let mut append = tx.prepare("INSERT INTO messages (conversation_id,position,agent_id,payload) VALUES (?,?,?,?)")?;
                let mut position = 0;
                for row in prefix {
                    if !matches!(row["role"].as_str(), Some("user" | "assistant"))
                        || row["content"] == ""
                        || row["steering"] == "unapplied"
                    {
                        continue;
                    }
                    let mut payload =
                        json!({"type":"message","role":row["role"],"content":row["content"]});
                    if let Some(images) = row["images"].as_array() {
                        for image in images {
                            tx.execute("INSERT OR IGNORE INTO conversation_images
                                SELECT ?1,digest,body FROM conversation_images WHERE conversation_id=?2 AND digest=?3",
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
            if branch {
                tx.execute("UPDATE conversations SET branch_group=coalesce(branch_group,hex(randomblob(16))) WHERE id=?",[source.id])?;
                tx.execute("UPDATE conversations SET branch_group=(SELECT branch_group FROM conversations WHERE id=?) WHERE id=?",params![source.id,id])?;
            }
            tx.commit()?;
            id
        };
        self.info(id)
    }
}
