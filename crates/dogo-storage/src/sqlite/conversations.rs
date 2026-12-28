use super::SqliteStore;
use crate::conversation::{AttributedMessage, ConversationInfo, Message, TurnMessages};
use rusqlite::{Connection, Result, Row, Transaction, params};
use serde_json::json;

/// SQLite 增量保存的起点，随加载结果交给调用方，成功保存时消费。
pub struct SaveCheckpoint {
    /// 已还原的内存记录数。旧格式的一行可能展开为多条记录。
    saved_len: usize,
    /// 本会话下一条数据库记录的顺序号。
    pub next_position: i64,
    /// 本轮开始前的行数。仅排除原任务自己的停止快照。
    pub context_position: i64,
    scope: Option<String>,
}

impl SaveCheckpoint {
    /// 执行者过滤了不可见的记录，增量起点跟随过滤后的内存长度，数据库位置保持不变。
    pub fn bind(&mut self, scope: String, visible: usize) {
        self.saved_len = visible;
        self.scope = Some(scope);
    }
}

pub(super) fn init_child_history(db: &Connection) -> Result<()> {
    if !db.column_exists(None, "conversations", "branch_group")? {
        db.execute_batch("ALTER TABLE conversations ADD COLUMN branch_group TEXT")?;
    }
    if !db.column_exists(None, "conversations", "branch_parent_id")? {
        db.execute_batch("ALTER TABLE conversations ADD COLUMN branch_parent_id INTEGER REFERENCES conversations(id) ON DELETE SET NULL;
            ALTER TABLE conversations ADD COLUMN branch_position INTEGER;
            ALTER TABLE conversations ADD COLUMN branch_start INTEGER;
            CREATE INDEX conversations_branch_parent ON conversations(branch_parent_id);")?;
    }
    for column in ["pinned", "archived", "last_grant_id"] {
        if !db.column_exists(None, "conversations", column)? {
            db.execute_batch(&format!(
                "ALTER TABLE conversations ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
    }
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

pub(super) fn busy(db: &Connection, chat: i64) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE conversation_id=?1
        AND status IN ('queued','running','stopping','paused'))
        OR EXISTS(SELECT 1 FROM schedules WHERE chat=?1 AND due>0)
        OR EXISTS(SELECT 1 FROM task_plans WHERE owner=?1 AND active)
        OR EXISTS(SELECT 1 FROM conversations c JOIN runs r ON r.conversation_id=c.id
                  WHERE c.parent_conversation_id=?1 AND r.status IN ('queued','running','stopping'))",
        [chat],
        |r| r.get(0),
    )
}

/// 仅在调用方的事务内执行。保留原任务及请求 ID 供审计和去重，永久切断恢复、文件写回和工具回放。
pub(super) fn rebind_chat(db: &Connection, chat: i64, project: Option<i64>) -> Result<bool> {
    let previous: Option<i64> = db.query_row(
        "SELECT project_id FROM conversations WHERE id=? AND parent_conversation_id IS NULL",
        [chat],
        |r| r.get(0),
    )?;
    if previous == project {
        return Ok(true);
    }
    if busy(db, chat)? {
        return Ok(false);
    }
    // 移动单个会话不能建立跨项目的返回/结论通道。
    db.execute("UPDATE conversations SET branch_parent_id=NULL, branch_position=NULL, branch_start=NULL WHERE branch_parent_id=?",[chat])?;
    db.execute("UPDATE conversations SET branch_group=NULL, branch_parent_id=NULL, branch_position=NULL, branch_start=NULL WHERE id=?",[chat])?;
    db.execute("UPDATE conversations SET project_id=?2,
        last_grant_id=coalesce((SELECT max(id) FROM command_grants),0) WHERE id=?1 OR parent_conversation_id=?1",params![chat,project])?;
    db.execute(
        "UPDATE messages SET context_scope=NULL WHERE conversation_id=?1
        OR conversation_id IN (SELECT id FROM conversations WHERE parent_conversation_id=?1)",
        [chat],
    )?;
    db.execute("UPDATE runs SET detached=1 WHERE conversation_id=?", [chat])?;
    db.execute(
        "DELETE FROM run_checkpoints WHERE run_id IN (SELECT id FROM runs WHERE conversation_id=?)",
        [chat],
    )?;
    db.execute(
        "DELETE FROM command_grants WHERE conversation_id=?1 OR run_id IN
        (SELECT id FROM runs WHERE conversation_id=?1)",
        [chat],
    )?;
    Ok(true)
}

#[derive(Default)]
pub struct ConversationQuery<'a> {
    pub default_agent_id: Option<i64>,
    pub project_id: Option<i64>,
    pub participant_agent_id: Option<i64>,
    pub chat_id: Option<i64>,
    pub branch_group: Option<&'a str>,
    pub search: Option<&'a str>,
    pub archived: bool,
    pub ordinary: bool,
    pub limit: Option<u32>,
    pub after: Option<(bool, String, i64)>,
}

#[derive(serde::Serialize)]
pub struct ConversationPage {
    pub conversations: Vec<ConversationInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

impl ConversationQuery<'_> {
    // 使用排序三元组翻页。删除上页最后一条或插入新会话都不会使游标失效。
    fn sql(&self) -> (String, Vec<rusqlite::types::Value>) {
        use rusqlite::types::Value;
        let mut filters = vec!["parent_conversation_id IS NULL", "archived=?"];
        let mut values = vec![Value::Integer(self.archived as i64)];
        if self.ordinary {
            filters.push("project_id IS NULL");
        }
        for (filter, id) in [
            ("default_agent_id=?", self.default_agent_id),
            ("project_id=?", self.project_id),
            ("id=?", self.chat_id),
            (
                "id IN (SELECT conversation_id FROM messages WHERE agent_id=?)",
                self.participant_agent_id,
            ),
        ] {
            if let Some(id) = id {
                filters.push(filter);
                values.push(Value::Integer(id));
            }
        }
        if let Some(group) = self.branch_group {
            filters.push("branch_group=?");
            values.push(Value::Text(group.to_owned()));
        }
        if let Some(query) = self.search.map(str::trim).filter(|s| !s.is_empty()) {
            filters.push(
                "(instr(lower(coalesce(title,'')),lower(?))>0 OR EXISTS (
                SELECT 1 FROM message_search m WHERE m.conversation_id=conversations.id
                AND instr(m.body,lower(?))>0))",
            );
            values.extend([Value::Text(query.to_owned()), Value::Text(query.to_owned())]);
        }
        if let Some((pinned, updated, id)) = &self.after {
            filters.push("(pinned,updated_at,id)<(?,?,?)");
            values.extend([
                Value::Integer(*pinned as i64),
                Value::Text(updated.clone()),
                Value::Integer(*id),
            ]);
        }
        let filter = filters.join(" AND ");
        let sql = format!(
            "SELECT id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id,
             parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start,
             updated_at FROM conversations WHERE {filter}
             ORDER BY pinned DESC, updated_at DESC, id DESC LIMIT ?"
        );
        values.push(Value::Integer(
            self.limit.map_or(-1, |n| i64::from(n.clamp(1, 200)) + 1),
        ));
        (sql, values)
    }
}

impl SqliteStore {
    pub fn organize_chat(
        &self,
        chat: i64,
        project: Option<Option<i64>>,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> Result<Option<ConversationInfo>> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if let Some(target) = project
            && !rebind_chat(&tx, chat, target)?
        {
            return Ok(None);
        }
        if archived == Some(true) && busy(&tx, chat)? {
            return Ok(None);
        }
        let info = tx.query_row(
            "UPDATE conversations SET pinned=coalesce(?2,pinned), archived=coalesce(?3,archived)
             WHERE id=?1 AND parent_conversation_id IS NULL
             RETURNING id, coalesce(title,'新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start",
            params![chat,pinned,archived], conversation_info)?;
        tx.commit()?;
        Ok(Some(info))
    }

    /// 创建一个空会话，返回客户端后续发送消息时使用的 ID 和初始标题。
    pub fn create(&self, agent_id: i64, project_id: Option<i64>) -> Result<ConversationInfo> {
        Self::insert_chat(&self.db(), agent_id, project_id, None)
    }
    pub(super) fn insert_chat(
        db: &Connection,
        agent_id: i64,
        project_id: Option<i64>,
        title: Option<&str>,
    ) -> Result<ConversationInfo> {
        db.query_row(
            "INSERT INTO conversations (default_agent_id, project_id,title) SELECT id, ?2,?3 FROM agents WHERE id = ?1 AND deleted=0
             RETURNING id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start",
            params![agent_id, project_id,title],
            conversation_info,
        )
    }

    /// 存储层的完整列表供内部使用。桌面端始终通过 list_page 指定页大小。
    pub fn list(
        &self,
        default_agent_id: Option<i64>,
        project_id: Option<i64>,
        participant_agent_id: Option<i64>,
        search: Option<&str>,
    ) -> Result<Vec<ConversationInfo>> {
        Ok(self
            .list_page(ConversationQuery {
                default_agent_id,
                project_id,
                participant_agent_id,
                search,
                ..Default::default()
            })?
            .conversations)
    }

    pub fn list_page(&self, query: ConversationQuery<'_>) -> Result<ConversationPage> {
        let (sql, values) = query.sql();
        let db = self.db();
        let mut statement = db.prepare_cached(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(values))?;
        let mut conversations = Vec::new();
        let mut cursor = None;
        let mut next = None;
        while let Some(row) = rows.next()? {
            if query
                .limit
                .is_some_and(|n| conversations.len() == n.clamp(1, 200) as usize)
            {
                next = cursor;
                break;
            }
            let info = conversation_info(row)?;
            cursor = Some((info.pinned, row.get::<_, String>(12)?, info.id));
            conversations.push(info);
        }
        if conversations.is_empty() {
            for id in query
                .default_agent_id
                .into_iter()
                .chain(query.participant_agent_id)
            {
                db.query_row("SELECT id FROM agents WHERE id = ?1", [id], |_| Ok(()))?;
            }
        }
        Ok(ConversationPage {
            conversations,
            next: next.map(|cursor| json!(cursor).to_string()),
        })
    }

    /// 按 ID 查会话标题，找不到时返回数据库查询错误。
    pub fn info(&self, id: i64) -> Result<ConversationInfo> {
        self.db().query_row(
            "SELECT id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start FROM conversations WHERE id = ?1",
            [id],
            conversation_info,
        )
    }

    /// 改标题或交接默认助手。已经保存的消息保留原执行者。
    pub fn update_conversation(
        &self,
        id: i64,
        title: Option<&str>,
        default_agent_id: Option<i64>,
    ) -> Result<ConversationInfo> {
        self.db().query_row(
            "UPDATE conversations SET title = coalesce(?2, title),
                default_agent_id = coalesce(?3, default_agent_id) WHERE id = ?1 AND parent_conversation_id IS NULL
             AND (?3 IS NULL OR EXISTS(SELECT 1 FROM agents WHERE id=?3 AND deleted=0))
             RETURNING id, coalesce(title, '新对话'), default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start",
            params![id, title, default_agent_id],
            conversation_info,
        )
    }

    /// 删除顶级会话，子会话及全部消息由 SQLite 在同一事务中级联删除。
    pub fn delete(&self, id: i64) -> Result<()> {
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
    pub fn children(&self, parent_id: i64) -> Result<Vec<ConversationInfo>> {
        self.db().prepare(
            "SELECT id, title, default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start
             FROM conversations WHERE parent_conversation_id = ?1
             AND NOT EXISTS(SELECT 1 FROM runs r JOIN task_runs t ON t.run=r.id WHERE r.conversation_id=conversations.id)
             ORDER BY id",
        )?.query_map([parent_id], conversation_info)?.collect()
    }

    /// 子任务成功后才分配 ID 并一次写入整段独立历史；复制的是父会话在库中的项目。
    pub fn save_child(
        &self,
        parent_id: i64,
        call_id: &str,
        executor_id: i64,
        task: &str,
        messages: &[Message],
    ) -> Result<i64> {
        let encoded: Vec<_> = messages.iter().map(Message::to_string).collect();
        let mut db = self.db();
        let tx = db.transaction()?;
        let child_id = tx.query_row(
            "INSERT INTO conversations (parent_conversation_id, parent_call_id, default_agent_id, project_id, title)
             SELECT id, ?2, ?3, project_id, substr(?4, 1, 40) FROM conversations
             WHERE id = ?1 AND parent_conversation_id IS NULL RETURNING id",
            params![parent_id, call_id, executor_id, task],
            |row| row.get(0),
        )?;
        insert_messages(&tx, child_id, executor_id, 0, &encoded, None)?;
        tx.commit()?;
        Ok(child_id)
    }

    // ******************************** 读取历史与保存回合 ********************************

    /// 读出按位置排序的历史。旧格式的一行可能还原成多条记录，这些记录属于同一执行者。
    pub fn read_messages(
        &self,
        conversation_id: i64,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint)> {
        self.read_chunk(conversation_id, None, None)
            .map(|(a, b, _)| (a, b))
    }

    /// 同一任务恢复时会从断点重新接入本轮，不能再读一遍它自己的停止片段。
    pub fn read_for_run(
        &self,
        conversation_id: i64,
        run_id: i64,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint)> {
        self.read_range(conversation_id, None, None, Some(run_id), 0)
            .map(|(a, b, _)| (a, b))
    }

    pub fn read_chunk(
        &self,
        conversation_id: i64,
        limit: Option<u32>,
        before: Option<i64>,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint, Option<i64>)> {
        self.read_range(conversation_id, limit, before, None, 0)
    }

    /// 分支总结只需要分叉点后的独立讨论，跳过共享的历史前缀。
    pub fn branch_messages(
        &self,
        conversation_id: i64,
        start: i64,
    ) -> Result<Vec<AttributedMessage>> {
        self.read_range(conversation_id, None, None, None, start)
            .map(|(items, _, _)| items)
    }

    fn read_range(
        &self,
        conversation_id: i64,
        limit: Option<u32>,
        before: Option<i64>,
        exclude_run: Option<i64>,
        start: i64,
    ) -> Result<(Vec<AttributedMessage>, SaveCheckpoint, Option<i64>)> {
        use rusqlite::OptionalExtension;
        let db = self.db();
        let end = before.unwrap_or(i64::MAX);
        let first = if let Some(limit) = limit {
            db.query_row("SELECT position FROM messages WHERE conversation_id=? AND position<? AND json_valid(payload) AND json_extract(payload,'$.role')='user'
                        AND json_extract(payload,'$.dogo_steer') IS NULL ORDER BY position DESC LIMIT 1 OFFSET ?",
                        params![conversation_id,end,limit.clamp(1,100)-1],|r|r.get::<_,i64>(0)).optional()?.unwrap_or(0)
        } else {
            start
        };
        let earlier = if first > 0
            && limit.is_some()
            && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE conversation_id=? AND position<?)",
                params![conversation_id, first],
                |r| r.get::<_, bool>(0),
            )? {
            Some(first)
        } else {
            None
        };
        // 先取得同一快照的原文，再释放连接处理 JSON 和旧格式转换。
        let records = db
            .prepare_cached(
                "SELECT position, agent_id, payload,context_scope,stopped_run FROM messages
             WHERE conversation_id = ?1 AND position>=?2 AND position<?3 ORDER BY position",
            )?
            .query_map(params![conversation_id, first, end], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>>>()?;
        drop(db);
        let mut history = Vec::with_capacity(records.len());
        let mut next_position = 0;
        let mut context_position = 0;
        let mut restored = Vec::new();
        for (position, agent_id, raw, scope, stopped) in records {
            next_position = position + 1;
            if stopped.is_some() && stopped == exclude_run {
                continue;
            }
            context_position += 1;
            let item = serde_json::from_str(&raw).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            restore_item(item, &mut restored);
            history.extend(restored.drain(..).map(|payload| AttributedMessage {
                position,
                agent_id,
                payload,
                scope: scope.clone(),
                stopped_run: stopped,
            }));
        }
        let checkpoint = SaveCheckpoint {
            saved_len: history.len(),
            next_position,
            context_position,
            scope: None,
        };
        Ok((history, checkpoint, earlier))
    }

    /// 在一个事务中追加本回合的新记录、更新会话时间，并用首条提问的前 40 个字符命名新会话。
    pub fn save_turn(
        &self,
        conversation: TurnMessages<'_>,
        checkpoint: SaveCheckpoint,
        executor_agent_id: i64,
        run_id: i64,
        changes: &[crate::workspace::Delta],
        preview: bool,
    ) -> Result<ConversationInfo> {
        let messages = conversation.messages;
        let encoded: Vec<_> = messages
            .get(checkpoint.saved_len..)
            .ok_or(rusqlite::Error::InvalidQuery)?
            .iter()
            .map(Message::to_string)
            .collect();
        let answer = messages
            .last()
            .filter(|m| m["role"] == "assistant")
            .map(|m| match &m["content"] {
                serde_json::Value::String(text) => text.clone(),
                serde_json::Value::Array(parts) => parts
                    .iter()
                    .filter(|p| p["type"] == "output_text")
                    .filter_map(|p| p["text"].as_str())
                    .collect(),
                _ => String::new(),
            })
            .unwrap_or_default();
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
        // 恢复失败时仍可查看之前的片段，只有新结果成功提交时才把它替换掉。
        transaction.execute("DELETE FROM messages WHERE stopped_run=?", [run_id])?;
        transaction.execute("UPDATE task_nodes SET result=NULL WHERE run_id=?", [run_id])?;
        insert_messages(
            &transaction,
            conversation.conversation_id,
            executor_agent_id,
            checkpoint.next_position,
            &encoded,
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
             WHERE id = ?2 AND (parent_conversation_id IS NULL OR EXISTS(
                 SELECT 1 FROM task_runs t JOIN runs r ON t.run=r.id WHERE r.conversation_id=?2 AND t.run=?3 AND NOT r.detached
             )) RETURNING id, title, default_agent_id, project_id, parent_conversation_id, parent_call_id, pinned, archived, branch_group, branch_parent_id, branch_position, branch_start",
            params![first_question, conversation.conversation_id,run_id],
            conversation_info,
        )?;
        transaction.execute(
            "UPDATE runs SET status='succeeded',message_position=?3 WHERE id=?1 AND conversation_id=?2",
            params![run_id, conversation.conversation_id,checkpoint.next_position],
        )?;
        transaction.execute(
            "UPDATE task_runs SET answer=?2 WHERE run=?1",
            params![run_id, answer],
        )?;
        transaction.execute("UPDATE run_returns SET summary=substr(?2,1,1200) WHERE run=?1 AND outcome='succeeded' AND summary IS NULL",params![run_id,answer])?;
        transaction.commit()?;
        Ok(info)
    }
}

/// 只写用户原文、补充指令和已公开的流式正文，不复制推理、审批参数或未配对的工具调用。
pub(super) fn save_stopped(
    tx: &Transaction<'_>,
    run: i64,
    partial: &str,
    applied: usize,
) -> Result<()> {
    let (chat, agent, input): (i64, i64, String) = tx.query_row(
        "SELECT conversation_id, agent_id, input FROM runs WHERE id=?",
        [run],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    tx.execute("DELETE FROM messages WHERE stopped_run=?", [run])?;
    let mut position: i64 = tx.query_row(
        "SELECT coalesce(max(position)+1,0) FROM messages WHERE conversation_id=?",
        [chat],
        |r| r.get(0),
    )?;
    let mut insert = tx.prepare(
        "INSERT INTO messages(conversation_id,agent_id,position,payload,stopped_run,context_scope)
        VALUES(?1,?2,?3,?4,?5,(SELECT scope FROM run_checkpoints WHERE run_id=?5))",
    )?;
    let mut append = |payload: Message| -> Result<()> {
        insert.execute(params![chat, agent, position, payload, run])?;
        position += 1;
        Ok(())
    };
    let mut question = json!({"type":"message","role":"user","content":input});
    use rusqlite::OptionalExtension;
    let images: Option<Message> = tx
        .query_row(
            "SELECT json_extract(payload,'$.images') FROM run_requests WHERE run_id=?",
            [run],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(ids) = images {
        question["dogo_images"] = ids;
    }
    append(question)?;
    let mut q = tx.prepare(
        "SELECT ordinal,message,images FROM run_steering WHERE run_id=? ORDER BY ordinal",
    )?;
    let mut rows = q.query([run])?;
    while let Some(row) = rows.next()? {
        let ordinal: i64 = row.get(0)?;
        let text: String = row.get(1)?;
        let mut entry = json!({"type":"message","role":"user","content":text,
            "dogo_steer":ordinal,"pending":ordinal > applied as i64});
        let ids: serde_json::Value = row.get(2)?;
        if ids != json!([]) {
            entry["dogo_images"] = ids;
        }
        append(entry)?;
    }
    // 即使还没收到首个字，也要有一条可供客户端展示“已停止”的记录。
    append(json!({"type":"message","role":"assistant","content":partial}))?;
    tx.execute(
        "UPDATE conversations SET title=coalesce(title,substr(?,1,40)),
         updated_at=strftime('%Y-%m-%d %H:%M:%f','now') WHERE id=?",
        params![input, chat],
    )?;
    Ok(())
}

fn insert_messages(
    tx: &Transaction<'_>,
    conversation_id: i64,
    agent_id: i64,
    start: i64,
    messages: &[String],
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
        pinned: row.get(6)?,
        archived: row.get(7)?,
        branch_group: row.get(8)?,
        branch_parent_id: row.get(9)?,
        branch_position: row.get(10)?,
        branch_start: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::DEFAULT_AGENT_ID;
    use std::path::Path;

    #[test]
    fn search_updates_are_atomic_and_never_bridge_message_parts() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let matches =
            |q: &str| -> Result<bool> { Ok(!store.list(None, None, None, Some(q))?.is_empty()) };
        let parts = json!({"role":"assistant","content":[{"type":"output_text","text":"你好 DogO"},
            {"type":"refusal","refusal":"暂时拒绝"},{"type":"reasoning_text","text":"密码"}]});
        store.db().execute(
            "INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(?,1,0,?)",
            params![chat, parts],
        )?;
        assert!(matches("好")? && matches("DOGo")? && matches("时拒")?);
        assert!(!matches("o暂")? && !matches("密码")?);
        let edit = json!({"role":"user","content":"新词 %_"});
        {
            let mut db = store.db();
            let tx = db.transaction()?;
            tx.execute("UPDATE messages SET payload=?", [&edit])?;
            tx.rollback()?;
        }
        assert!(matches("你好")? && !matches("新词")?);
        store
            .db()
            .execute("UPDATE messages SET payload=?", [edit])?;
        assert!(!matches("你好")? && matches("%_")? && !matches("Z%")?);
        store.delete(chat)?;
        assert!(
            !store
                .db()
                .prepare("SELECT 1 FROM message_search")?
                .exists([])?
        );
        Ok(())
    }

    #[test]
    fn cursor_uses_pinning_timestamp_and_id_even_if_previous_row_is_gone() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        for _ in 0..6 {
            store.create(1, None)?;
        }
        store
            .db()
            .execute_batch("UPDATE conversations SET updated_at='same',pinned=(id IN (1,4))")?;
        let mut query = ConversationQuery {
            limit: Some(2),
            ..Default::default()
        };
        let pages = [[4, 1], [6, 5], [3, 2]];
        for ids in pages {
            let page = store.list_page(query)?;
            assert_eq!(
                page.conversations
                    .iter()
                    .map(|row| row.id)
                    .collect::<Vec<_>>(),
                ids
            );
            store.delete(ids[1])?;
            query = ConversationQuery {
                after: page.next.map(|value| serde_json::from_str(&value).unwrap()),
                limit: Some(2),
                ..Default::default()
            };
            assert_eq!(query.after.is_none(), ids == [3, 2]);
        }
        Ok(())
    }

    #[test]
    fn query_plan_on_ten_thousand_messages() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let db = store.db();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000)
            INSERT INTO conversations(id,title) SELECT i,'对话'||i FROM n;
            WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<9999)
            INSERT INTO messages(conversation_id,agent_id,position,payload)
                SELECT 1+i/10,1,i%10,json_object('role','user','content','正文'||i) FROM n;",
        )?;
        let (sql, values) = ConversationQuery {
            search: Some("无结果"),
            limit: Some(80),
            ..Default::default()
        }
        .sql();
        let plan = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?
            .query_map(rusqlite::params_from_iter(values), |r| {
                r.get::<_, String>(3)
            })?
            .collect::<Result<Vec<_>>>()?
            .join(" | ");
        println!("{plan}");
        assert!(
            plan.contains("conversations_sidebar") && plan.contains("SEARCH m USING PRIMARY KEY"),
            "{plan}"
        );
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        Ok(())
    }

    #[test]
    fn moving_chat_detaches_runs_and_grants_even_with_the_same_directory() -> Result<()> {
        use crate::sqlite::Grant;
        let store = SqliteStore::open(Path::new(":memory:"), "test")?
            .with_default_workspace("/shared".into())?;
        let target = store.create_project("同目录", Some("/shared"))?.id;
        let workspace = store.available_workspaces(None)?[0].id;
        let chat = store.create(1, None)?.id;
        let child = store.save_child(chat, "child", 1, "任务", &[])?;
        let mut policy = store.tool_policy(1)?;
        policy.run_command = true;
        assert!(store.save_tool_policy(1, &policy)?);
        let run = store.create_run(
            chat,
            1,
            Some(workspace),
            "问题",
            &json!({"request_id":"first"}),
        )?;
        let move_in = || store.organize_chat(chat, Some(Some(target)), None, None);
        assert!(move_in()?.is_none());
        store.set_run_status(run, "running", None, &[])?;
        let grant = Grant {
            run,
            workspace,
            agent: 1,
            command: "build",
            isolated: false,
        };
        store.grant_command(&grant, "workspace", 1, 0)?;
        store.grant_command(&grant, "session", 1, 0)?;
        assert!(store.open_checkpoint(run, "original", 0, &None)?);
        store.stop_active_run(run, &[], "部分回答", 0)?;
        assert!(store.resume_payload(chat, run)?.is_some());
        assert_eq!(move_in()?.unwrap().project_id, Some(target));
        assert_eq!(store.info(child)?.project_id, Some(target));
        assert_eq!(
            store.read_messages(chat)?.0[1].payload["content"],
            "部分回答"
        );
        assert_eq!(store.admission(chat, "first")?.unwrap().0, run);
        assert!(store.resume_payload(chat, run)?.is_none());
        assert_eq!(store.grants(1)?.len(), 1);
        let next = store.create_run(chat, 1, Some(workspace), "新问题", &json!({}))?;
        store.set_run_status(next, "running", None, &[])?;
        let current = Grant { run: next, ..grant };
        assert_eq!(store.temporary_grant(&current)?, None);
        store.grant_command(&current, "session", 1, 0)?;
        assert_eq!(store.temporary_grant(&current)?.as_deref(), Some("session"));
        store.set_run_status(next, "succeeded", None, &[])?;
        store.organize_chat(chat, Some(None), None, None)?.unwrap();
        assert_eq!(store.info(child)?.project_id, None);
        Ok(())
    }

    #[test]
    fn each_stop_advances_history_but_does_not_invalidate_its_own_checkpoint() {
        let store = SqliteStore::open(Path::new(":memory:"), "model").unwrap();
        let chat = store.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let stop = |text: &str, position| {
            let run = store
                .create_run(chat, DEFAULT_AGENT_ID, None, text, &json!({}))
                .unwrap();
            let (history, cursor) = store.read_for_run(chat, run).unwrap();
            assert_eq!(history.len() as i64, position);
            assert_eq!(cursor.context_position, position);
            assert!(
                store
                    .open_checkpoint(run, "scope", position, &None)
                    .unwrap()
            );
            store.stop_active_run(run, &[], "", 0).unwrap();
            let (restored, cursor) = store.read_for_run(chat, run).unwrap();
            assert_eq!(restored.len() as i64, position);
            assert_eq!(cursor.context_position, position);
            assert_eq!(cursor.next_position, position + 2);
            assert!(store.resume_payload(chat, run).unwrap().is_some());
            run
        };
        let first = stop("第一次", 0);
        stop("第二次", 2);
        assert!(store.resume_payload(chat, first).unwrap().is_none());
        let (history, _) = store.read_messages(chat).unwrap();
        assert_eq!(history.len(), 4);
        assert_eq!(history[0].payload["content"], "第一次");
        assert_eq!(history[2].payload["content"], "第二次");
    }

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
}
