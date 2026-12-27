//! 会话加载、消息历史和恢复；每次模型输入的裁剪由 context 负责。
mod branches;
pub use branches::ForkQuestion;
mod control;
mod history;
mod records;
mod recovery;
mod steering;
pub use history::Page;
pub(crate) use history::snapshot;
pub use records::ConversationPort;
pub(crate) use recovery::restore_messages;
use serde_json::json;
pub(crate) use steering::Steering;

// ******************************** 会话与消息记录 ********************************

pub(crate) use dogo_agent::MessageHistory;
pub(crate) use dogo_ai::{Message, assistant_text};

pub(crate) use dogo_storage::conversation::{AttributedMessage, ConversationInfo};
use dogo_storage::{SaveCheckpoint, SqliteStore};

/// 会话所属项目和共享的消息历史。每次执行使用的助手由本回合单独指定。
pub(crate) struct Conversation {
    pub(crate) info: ConversationInfo,
    pub(crate) project: Option<crate::project::Project>,
    pub(crate) history: MessageHistory,
}

impl Conversation {
    /// 加载模型可见的历史，持久化位置始终按原始记录递增。
    pub(crate) fn load(
        store: &SqliteStore,
        id: i64,
        run_id: i64,
        executor_agent_id: i64,
        scope: String,
        mode: crate::agent::HistoryMode,
        share_images: bool,
    ) -> rusqlite::Result<(Conversation, SaveCheckpoint)> {
        let info = store.info(id)?;
        let project = info.project_id.map(|id| store.project(id)).transpose()?;
        let (mut history, mut checkpoint) = store.read_for_run(id, run_id)?;
        // 原图可能从本地 OCR 切到云端。跨执行范围的读取须显式选择，不改会话原件。
        if !share_images {
            for row in &mut history {
                if row.scope.as_deref() != Some(scope.as_str())
                    && row.payload["role"] == "user"
                    && let Some(fields) = row.payload.as_object_mut()
                    && fields.remove("dogo_images").is_some()
                    && let Some(serde_json::Value::String(text)) = fields.get_mut("content")
                {
                    text.push_str("\n[此处有历史图片，用户尚未授权本轮读取]");
                }
            }
        }
        let history = Self::for_executor(store, history, executor_agent_id, &scope, mode)?;
        checkpoint.bind(scope, history.messages().len());
        Ok((
            Conversation {
                info,
                project,
                history,
            },
            checkpoint,
        ))
    }

    /// Never carry provider-specific or hidden tool records across an execution boundary.
    fn for_executor(
        store: &SqliteStore,
        history: Vec<AttributedMessage>,
        executor_agent_id: i64,
        scope: &str,
        mode: crate::agent::HistoryMode,
    ) -> rusqlite::Result<MessageHistory> {
        use crate::agent::HistoryMode;
        if mode == HistoryMode::Current {
            return Ok(MessageHistory::default());
        }
        let mut messages = Vec::new();
        // 跨目录或助手只保留时间线上可见的答复，跳过工具调用前的中间文字。
        let mut history = history;
        for turn in history.chunk_by_mut(|_, next| {
            next.payload["role"] != "user" || next.payload.get("dogo_steer").is_some()
        }) {
            if let Some(last_tool) = turn
                .iter()
                .rposition(|r| r.payload["type"] == "function_call_output")
            {
                for row in &mut turn[..last_tool] {
                    if row.payload["role"] == "assistant"
                        && (mode != HistoryMode::Same
                            || row.agent_id != executor_agent_id
                            || row.scope.as_deref() != Some(scope))
                    {
                        row.payload = serde_json::Value::Null;
                    }
                }
            }
        }
        let mut records = history.into_iter().peekable();
        while let Some(record) = records.next() {
            let item = record.payload;
            let same = mode == HistoryMode::Same && record.agent_id == executor_agent_id;
            if let Some(run) = record.stopped_run {
                let mut snapshot = vec![item];
                while let Some(row) = records.next_if(|r| r.stopped_run == Some(run)) {
                    snapshot.push(row.payload);
                }
                let exchange = if same {
                    restore_messages(store.stopped_exchange(run, scope)?)
                } else {
                    Vec::new()
                };
                recovery::append(&mut messages, snapshot, exchange);
            } else if same && record.scope.as_deref() == Some(scope) {
                messages.push(item);
            } else if item["role"] == "user" {
                messages.push(public_user(&item));
            } else if let Some(text) = assistant_text(&item) {
                messages.push(json!({"type":"message","role":"assistant","content":text}));
            }
        }
        Ok(messages.into())
    }
}

fn public_user(item: &Message) -> Message {
    let mut user = json!({"type":"message","role":"user","content":item["content"]});
    if let Some(images) = item.get("dogo_images") {
        user["dogo_images"] = images.clone();
    }
    if let Some(ordinal) = item["dogo_steer"].as_u64() {
        user["dogo_steer"] = json!(ordinal);
    }
    user
}
