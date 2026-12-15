use super::SqliteStore;
use crate::conversation::{AttributedMessage, Conversation, ConversationInfo, Message};
use rusqlite::{Connection, Result, Row, Transaction, params};
use serde_json::json;

/// SQLite 增量保存的起点，随加载结果交给调用方，成功保存时消费。
pub(crate) struct SaveCheckpoint {
    /// 已还原的内存记录数。旧格式的一行可能展开为多条记录。
    saved_len: usize,
    /// 本会话下一条数据库记录的顺序号。
    pub(crate) next_position: i64,
    scope: Option<String>,
}

pub(super) fn init_child_history(db: &Connection) -> Result<()> {
    let has_parent: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'parent_conversation_id')",
        [], |row| row.get(0),
    )?;
    if !has_parent {
        db.execute_batch(
            "ALTER TABLE conversations ADD COLUMN parent_conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE;
             ALTER TABLE conversations ADD COLUMN parent_call_id TEXT
             CHECK ((parent_conversation_id IS NULL) = (parent_call_id IS NULL));",
        )?;
    }
    // SQLite 的 messages 外键原先没有 ON DELETE CASCADE。每个被删除的会话都先清理自己的消息。
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS conversations_parent ON conversations(parent_conversation_id, id)
         WHERE parent_conversation_id IS NOT NULL;
         CREATE TRIGGER IF NOT EXISTS delete_conversation_messages BEFORE DELETE ON conversations
         BEGIN DELETE FROM messages WHERE conversation_id = OLD.id; END;",
    )
}

impl SqliteStore {
    /// 创建一个空会话，返回网页后续发送消息时使用的 ID 和初始标题。
    pub(crate) fn create(
        &self,
        agent_id: i64,
        project_id: Option<i64>,
    ) -> Result<ConversationInfo> {
        self.db().query_row(
            "INSERT INTO conversations (default_agent_id, project_id) SELECT id, ?2 FROM agents WHERE id = ?1
             RETURNING id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id",
            params![agent_id, project_id],
            conversation_info,
        )
    }

    /// 按最近更新时间列出会话，时间相同时将 ID 较大的排在前面。
    pub(crate) fn list(
        &self,
        default_agent_id: Option<i64>,
        project_id: Option<i64>,
        participant_agent_id: Option<i64>,
        search: Option<&str>,
    ) -> Result<Vec<ConversationInfo>> {
        let mut filters = vec!["parent_conversation_id IS NULL"];
        let mut ids = Vec::new();
        if let Some(id) = default_agent_id {
            filters.push("default_agent_id = ?");
            ids.push(id);
        }
        if let Some(id) = project_id {
            filters.push("project_id = ?");
            ids.push(id);
        }
        if let Some(id) = participant_agent_id {
            filters.push("id IN (SELECT conversation_id FROM messages WHERE agent_id = ?)");
            ids.push(id);
        }
        let mut values: Vec<rusqlite::types::Value> = ids.into_iter().map(Into::into).collect();
        if let Some(query) = search.map(str::trim).filter(|s| !s.is_empty()) {
            // Search visible user and assistant text only. Exclude tools and private reasoning.
            filters.push("(instr(lower(coalesce(title,'')),lower(?))>0 OR EXISTS (
                SELECT 1 FROM messages m WHERE m.conversation_id=conversations.id
                AND json_extract(m.payload,'$.role') IN ('user','assistant')
                AND (CASE json_type(m.payload,'$.content')
                    WHEN 'text' THEN instr(lower(json_extract(m.payload,'$.content')),lower(?))>0
                    WHEN 'array' THEN EXISTS (SELECT 1 FROM json_each(m.payload,'$.content') part
                        WHERE json_extract(part.value,'$.type') IN ('output_text','refusal')
                        AND instr(lower(coalesce(json_extract(part.value,'$.text'),json_extract(part.value,'$.refusal'))),lower(?))>0)
                    ELSE 0 END)))");
            values.extend((0..3).map(|_| rusqlite::types::Value::Text(query.to_owned())));
        }
        let filter = filters.join(" AND ");
        let db = self.db();
        let list = db
            .prepare(&format!(
                "SELECT id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id FROM conversations
                 WHERE {filter} ORDER BY updated_at DESC, id DESC"
            ))?
            .query_map(rusqlite::params_from_iter(values), conversation_info)?
            .collect::<Result<Vec<_>>>()?;
        if list.is_empty() {
            for id in default_agent_id.into_iter().chain(participant_agent_id) {
                db.query_row("SELECT id FROM agents WHERE id = ?1", [id], |_| Ok(()))?;
            }
        }
        Ok(list)
    }

    /// 按 ID 查会话标题，找不到时返回数据库查询错误。
    pub(crate) fn info(&self, id: i64) -> Result<ConversationInfo> {
        self.db().query_row(
            "SELECT id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id FROM conversations WHERE id = ?1",
            [id],
            conversation_info,
        )
    }

    /// 改标题或交接默认助手。已经保存的消息保留原执行者。
    pub(crate) fn update_conversation(
        &self,
        id: i64,
        title: Option<&str>,
        default_agent_id: Option<i64>,
    ) -> Result<ConversationInfo> {
        self.db().query_row(
            "UPDATE conversations SET title = coalesce(?2, title),
                default_agent_id = coalesce(?3, default_agent_id) WHERE id = ?1 AND parent_conversation_id IS NULL
             RETURNING id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id",
            params![id, title, default_agent_id],
            conversation_info,
        )
    }

    /// 删除顶级会话，子会话及全部消息由 SQLite 在同一事务中级联删除。
    pub(crate) fn delete(&self, id: i64) -> Result<()> {
        if self.db().execute(
            "DELETE FROM conversations WHERE id = ?1 AND parent_conversation_id IS NULL",
            [id],
        )? == 0
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    /// 根据父会话列出已成功完成的委托。子会话只出现在父会话的历史里。
    pub(crate) fn children(&self, parent_id: i64) -> Result<Vec<ConversationInfo>> {
        self.db().prepare(
            "SELECT id, title, default_agent_id, project_id, parent_conversation_id, parent_call_id
             FROM conversations WHERE parent_conversation_id = ?1 ORDER BY id",
        )?.query_map([parent_id], conversation_info)?.collect()
    }

    /// 子任务成功后才分配 ID 并一次写入整段独立历史；复制的是父会话在库中的项目。
    pub(crate) fn save_child(
        &self,
        parent_id: i64,
        call_id: &str,
        executor_id: i64,
        task: &str,
        messages: &[Message],
    ) -> Result<i64> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let child_id = tx.query_row(
            "INSERT INTO conversations (parent_conversation_id, parent_call_id, default_agent_id, project_id, title)
             SELECT id, ?2, ?3, project_id, substr(?4, 1, 40) FROM conversations
             WHERE id = ?1 AND parent_conversation_id IS NULL RETURNING id",
            params![parent_id, call_id, executor_id, task],
            |row| row.get(0),
        )?;
        insert_messages(&tx, child_id, executor_id, 0, messages, None)?;
        tx.commit()?;
        Ok(child_id)
    }

    // ******************************** 读取历史与保存回合 ********************************

    /// 读出按位置排序的历史。旧格式的一行可能还原成多条记录，这些记录属于同一执行者。
    pub(crate) fn read_messages(
        &self,
        conversation_id: i64,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint)> {
        self.read_chunk(conversation_id, None, None)
            .map(|(a, b, _)| (a, b))
    }
    pub(crate) fn read_chunk(
        &self,
        conversation_id: i64,
        limit: Option<u32>,
        before: Option<i64>,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint, Option<i64>)> {
        use rusqlite::OptionalExtension;
        let db = self.db();
        let end = before.unwrap_or(i64::MAX);
        let first = if let Some(limit) = limit {
            db.query_row("SELECT position FROM messages WHERE conversation_id=? AND position<? AND json_extract(payload,'$.role')='user' ORDER BY position DESC LIMIT 1 OFFSET ?",
                        params![conversation_id,end,limit.clamp(1,100)-1],|r|r.get::<_,i64>(0)).optional()?.unwrap_or(0)
        } else {
            0
        };
        let mut query = db.prepare(
            "SELECT position, agent_id, payload,context_scope FROM messages
             WHERE conversation_id = ?1 AND position>=?2 AND position<?3 ORDER BY position",
        )?;
        let mut rows = query.query(params![conversation_id, first, end])?;
        let mut history = Vec::new();
        let mut next_position = 0;
        let mut restored = Vec::new();
        while let Some(row) = rows.next()? {
            let position: i64 = row.get(0)?;
            let agent_id = row.get(1)?;
            let scope: Option<String> = row.get(3)?;
            restore_item(row.get(2)?, &mut restored);
            history.extend(restored.drain(..).map(|payload| AttributedMessage {
                position,
                agent_id,
                payload,
                scope: scope.clone(),
            }));
            next_position = position + 1;
        }
        let checkpoint = SaveCheckpoint {
            saved_len: history.len(),
            next_position,
            scope: None,
        };
        Ok((history, checkpoint, (first > 0).then_some(first)))
    }

    /// 加载模型可见的历史，持久化位置始终按原始记录递增。
    pub(crate) fn load(
        &self,
        id: i64,
        executor_agent_id: i64,
        scope: String,
        mode: crate::agent::HistoryMode,
    ) -> Result<(Conversation, SaveCheckpoint)> {
        let info = self.info(id)?;
        let project = info.project_id.map(|id| self.project(id)).transpose()?;
        let (history, mut checkpoint) = self.read_messages(id)?;
        let conversation =
            Conversation::for_executor(info, project, history, executor_agent_id, &scope, mode);
        checkpoint.saved_len = conversation.history.messages().len();
        checkpoint.scope = Some(scope);
        Ok((conversation, checkpoint))
    }

    /// 在一个事务中追加本回合的新记录、更新会话时间，并用首条提问的前 40 个字符命名新会话。
    pub(crate) fn save_turn(
        &self,
        conversation: &Conversation,
        checkpoint: SaveCheckpoint,
        executor_agent_id: i64,
        run_id: i64,
        changes: &[crate::tools::Delta],
        preview: bool,
    ) -> Result<ConversationInfo> {
        let mut db = self.db();
        let transaction = db.transaction()?;
        for change in changes {
            if preview {
                transaction.execute("INSERT INTO file_changes(run_id,path,before,after,current_body,origin,selection) VALUES(?1,?2,?3,?4,?3,'preview','[]')",params![run_id,change.path,change.before,change.after])?;
            } else {
                Self::journal(&transaction, run_id, change, "workflow")?;
            }
        }
        transaction.execute("DELETE FROM workflow_proposals WHERE step_id IN (SELECT id FROM run_steps WHERE run_id=?1)",[run_id])?;
        transaction.execute(
            "DELETE FROM step_outputs WHERE step_id IN (SELECT id FROM run_steps WHERE run_id=?)",
            [run_id],
        )?;
        transaction.execute("DELETE FROM run_checkpoints WHERE run_id=?", [run_id])?;
        transaction.execute("UPDATE task_nodes SET result=NULL WHERE run_id=?", [run_id])?;
        let messages = conversation.history.messages();
        insert_messages(
            &transaction,
            conversation.info.id,
            executor_agent_id,
            checkpoint.next_position,
            &messages[checkpoint.saved_len..],
            checkpoint.scope.as_deref(),
        )?;
        let first_question = if checkpoint.next_position == 0 {
            messages
                .first()
                .and_then(|message| message["content"].as_str())
        } else {
            None
        };
        let info = transaction.query_row(
            "UPDATE conversations SET title = coalesce(title, substr(?1, 1, 40), '新对话'),
                updated_at = strftime('%Y-%m-%d %H:%M:%f', 'now')
             WHERE id = ?2 AND parent_conversation_id IS NULL RETURNING id, title, default_agent_id, project_id, parent_conversation_id, parent_call_id",
            params![first_question, conversation.info.id],
            conversation_info,
        )?;
        transaction.execute(
            "UPDATE runs SET status='succeeded',message_position=?3 WHERE id=?1 AND conversation_id=?2",
            params![run_id, conversation.info.id,checkpoint.next_position],
        )?;
        transaction.commit()?;
        Ok(info)
    }
}

fn insert_messages(
    tx: &Transaction<'_>,
    conversation_id: i64,
    agent_id: i64,
    start: i64,
    messages: &[Message],
    scope: Option<&str>,
) -> Result<()> {
    let mut insert = tx.prepare("INSERT INTO messages (conversation_id, position, payload, agent_id,context_scope) VALUES (?1, ?2, ?3, ?4,?5)")?;
    for (offset, message) in messages.iter().enumerate() {
        insert.execute(params![
            conversation_id,
            start + offset as i64,
            message,
            agent_id,
            scope
        ])?;
    }
    Ok(())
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

/// 读取会话 ID、标题、所属助手和可选项目。
fn conversation_info(row: &Row<'_>) -> Result<ConversationInfo> {
    Ok(ConversationInfo {
        id: row.get(0)?,
        title: row.get(1)?,
        default_agent_id: row.get(2)?,
        project_id: row.get(3)?,
        parent_conversation_id: row.get(4)?,
        parent_call_id: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent::DEFAULT_AGENT_ID, tools::AgentToolRegistry};
    use std::{path::Path, sync::mpsc, time::Duration};

    #[test]
    fn child_save_is_atomic_and_parent_deletion_removes_child_history() {
        let store = SqliteStore::open(Path::new(":memory:"), "model").unwrap();
        let project = store.create_project("项目", None).unwrap();
        let parent = store.create(DEFAULT_AGENT_ID, Some(project.id)).unwrap();
        let messages = [
            json!({"type":"message","role":"user","content":"任务"}),
            json!({"type":"message","role":"assistant","content":"结果"}),
        ];
        store
            .db()
            .execute_batch(
                "CREATE TRIGGER reject_second_row BEFORE INSERT ON messages WHEN NEW.position = 1
             BEGIN SELECT RAISE(ABORT, '注入写入错误'); END;",
            )
            .unwrap();
        let save = || store.save_child(parent.id, "call-1", DEFAULT_AGENT_ID, "任务", &messages);
        assert!(save().is_err());
        assert!(store.children(parent.id).unwrap().is_empty());
        store
            .db()
            .execute_batch("DROP TRIGGER reject_second_row;")
            .unwrap();

        let child_id = save().unwrap();
        let child = store.info(child_id).unwrap();
        assert_eq!(child.parent_conversation_id, Some(parent.id));
        assert_eq!(child.parent_call_id.as_deref(), Some("call-1"));
        assert_eq!(child.project_id, parent.project_id);
        assert_eq!(store.children(parent.id).unwrap()[0].id, child_id);
        assert_eq!(
            store
                .list(None, Some(project.id), None, None)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(store.read_messages(child_id).unwrap().0.len(), 2);
        store.delete(parent.id).unwrap();
        assert!(matches!(
            store.info(child_id),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        assert!(store.read_messages(child_id).unwrap().0.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn waiting_for_the_tool_snapshot_leaves_a_worker_available() {
        let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
        let turn = AgentToolRegistry::new(store.clone())
            .turn(
                &store.agent(DEFAULT_AGENT_ID).unwrap(),
                None,
                None,
                Default::default(),
            )
            .unwrap();
        let timeout = Duration::from_secs(3);
        let (snapshot, responsive) = {
            let _db = store.db();
            let (started, waiting) = mpsc::channel();
            let snapshot = tokio::spawn(async move {
                started.send(()).unwrap();
                turn.snapshot(crate::tools::ToolScope::Standard)
                    .await
                    .unwrap();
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
