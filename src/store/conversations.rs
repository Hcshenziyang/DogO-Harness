use super::SqliteStore;
use crate::conversation::{Conversation, ConversationInfo, Message};
use rusqlite::{Result, Row, params};
use serde_json::json;

/// SQLite 增量保存的起点，随加载结果交给调用方，成功保存时消费。
pub(crate) struct SaveCheckpoint {
    /// 已还原的内存记录数。旧格式的一行可能展开为多条记录。
    saved_len: usize,
    /// 本会话下一条数据库记录的顺序号。
    next_position: i64,
}

impl SqliteStore {
    /// 创建一个空会话，返回网页后续发送消息时使用的 ID 和初始标题。
    pub(crate) fn create(&self, agent_id: i64) -> Result<ConversationInfo> {
        self.db().query_row(
            "INSERT INTO conversations (agent_id) SELECT id FROM agents WHERE id = ?1
             RETURNING id, coalesce(title, '新对话'), agent_id",
            [agent_id],
            conversation_info,
        )
    }

    /// 按最近更新时间列出会话，时间相同时将 ID 较大的排在前面。
    pub(crate) fn list(&self, agent_id: i64) -> Result<Vec<ConversationInfo>> {
        let list: Vec<_> = self
            .db()
            .prepare(
                "SELECT id, coalesce(title, '新对话'), agent_id FROM conversations
                      WHERE agent_id = ?1 ORDER BY updated_at DESC, id DESC",
            )?
            .query_map([agent_id], conversation_info)?
            .collect::<Result<_>>()?;
        if list.is_empty() {
            self.db().query_row(
                "SELECT id FROM agents WHERE id = ?1",
                [agent_id],
                |_| Ok(()),
            )?;
        }
        Ok(list)
    }

    /// 按 ID 查会话标题，找不到时返回数据库查询错误。
    pub(crate) fn info(&self, id: i64) -> Result<ConversationInfo> {
        self.db().query_row(
            "SELECT id, coalesce(title, '新对话'), agent_id FROM conversations WHERE id = ?1",
            [id],
            conversation_info,
        )
    }

    /// 显式标题优先于首轮自动生成的标题，包括首轮仍在运行时的改名。
    pub(crate) fn rename(&self, id: i64, title: &str) -> Result<ConversationInfo> {
        self.db().query_row(
            "UPDATE conversations SET title = ?2 WHERE id = ?1 RETURNING id, title, agent_id",
            params![id, title],
            conversation_info,
        )
    }

    /// 在同一事务中移除消息和会话。旧页面持有的 ID 不会再分配给新会话。
    pub(crate) fn delete(&self, id: i64) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM messages WHERE conversation_id = ?1", [id])?;
        if tx.execute("DELETE FROM conversations WHERE id = ?1", [id])? == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        tx.commit()
    }

    // ******************************** 读取历史与保存回合 ********************************

    /// 按数据库中的位置还原完整历史，同时记下下一次增量写入的起点。
    pub(crate) fn load(&self, id: i64) -> Result<(Conversation, SaveCheckpoint)> {
        let info = self.info(id)?;
        let agent = self.agent(info.agent_id)?.settings;
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT position, payload FROM messages WHERE conversation_id = ?1 ORDER BY position",
        )?;
        let rows = statement.query_map([id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Message>(1)?))
        })?;
        let mut messages = Vec::new();
        let mut next_position = 0;
        for row in rows {
            let (position, item) = row?;
            restore_item(item, &mut messages);
            next_position = position + 1;
        }
        let checkpoint = SaveCheckpoint {
            saved_len: messages.len(),
            next_position,
        };
        Ok((Conversation::new(info, agent, messages), checkpoint))
    }

    /// 在一个事务中追加本回合的新记录、更新会话时间，并用首条提问的前 40 个字符命名新会话。
    pub(crate) fn save_turn(
        &self,
        conversation: &Conversation,
        checkpoint: SaveCheckpoint,
    ) -> Result<ConversationInfo> {
        let mut db = self.db();
        let transaction = db.transaction()?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO messages (conversation_id, position, payload) VALUES (?1, ?2, ?3)",
            )?;
            for (offset, message) in conversation.messages()[checkpoint.saved_len..]
                .iter()
                .enumerate()
            {
                insert.execute(params![
                    conversation.info.id,
                    checkpoint.next_position + offset as i64,
                    message
                ])?;
            }
        }
        let first_question = if checkpoint.saved_len == 0 {
            conversation
                .messages()
                .first()
                .and_then(|message| message["content"].as_str())
        } else {
            None
        };
        let info = transaction.query_row(
            "UPDATE conversations SET title = coalesce(title, substr(?1, 1, 40), '新对话'),
                updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
             WHERE id = ?2 RETURNING id, title, agent_id",
            params![first_question, conversation.info.id],
            conversation_info,
        )?;
        transaction.commit()?;
        Ok(info)
    }
}

// ******************************** 数据库记录转换 ********************************

/// 把已有会话中的 Chat Completions 记录读成 Responses 输入项。原始数据库行保留。
fn restore_item(item: Message, messages: &mut Vec<Message>) {
    if item.get("type").is_some() {
        messages.push(item);
        return;
    }
    match item["role"].as_str() {
        Some("assistant") => {
            if let Some(text) = item["content"].as_str() {
                messages.push(json!({ "type": "message", "role": "assistant", "content": text }));
            }
            if let Some(calls) = item["tool_calls"].as_array() {
                for call in calls {
                    messages.push(json!({
                        "type": "function_call",
                        "call_id": call["id"],
                        "name": call["function"]["name"],
                        "arguments": call["function"]["arguments"]
                    }));
                }
            }
        }
        Some("tool") => messages.push(json!({
            "type": "function_call_output", "call_id": item["tool_call_id"], "output": item["content"]
        })),
        _ => messages.push(item),
    }
}

/// 读取会话 ID、标题和所属助手。
fn conversation_info(row: &Row<'_>) -> Result<ConversationInfo> {
    Ok(ConversationInfo {
        id: row.get(0)?,
        title: row.get(1)?,
        agent_id: row.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent::DEFAULT_AGENT_ID, tools::AgentToolRegistry};
    use std::{path::Path, sync::mpsc, time::Duration};

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn waiting_for_the_tool_snapshot_leaves_a_worker_available() {
        let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
        let turn = AgentToolRegistry::new(store.clone())
            .turn(DEFAULT_AGENT_ID, "")
            .unwrap();
        let timeout = Duration::from_secs(3);
        let (snapshot, responsive) = {
            let _db = store.db();
            let (started, waiting) = mpsc::channel();
            let snapshot = tokio::spawn(async move {
                started.send(()).unwrap();
                turn.snapshot().await.unwrap();
            });
            waiting.recv_timeout(timeout).unwrap();
            // 快照在等 SQLite 时，无关任务应能在锁释放前得到调度。
            let (pulse, received) = mpsc::channel();
            tokio::spawn(async move {
                let _ = pulse.send(());
            });
            (snapshot, received.recv_timeout(timeout).is_ok())
        };
        snapshot.await.unwrap();
        assert!(
            responsive,
            "工具快照等待 SQLite 时占住了唯一的 Tokio 工作线程"
        );
    }
}
