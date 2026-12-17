mod steering;
mod stopped;
mod window;
use serde_json::json;
pub(crate) use steering::Steering;
pub(crate) use stopped::restore_messages;
pub(crate) use window::window;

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
    ) -> rusqlite::Result<(Conversation, SaveCheckpoint)> {
        let info = store.info(id)?;
        let project = info.project_id.map(|id| store.project(id)).transpose()?;
        let (history, mut checkpoint) = store.read_for_run(id, run_id)?;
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
                stopped::append(&mut messages, snapshot, exchange);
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
    if let Some(ordinal) = item["dogo_steer"].as_u64() {
        user["dogo_steer"] = json!(ordinal);
    }
    user
}

/// Workflow sharing is opt-in. Include only complete public text from the end.
pub(crate) fn visible_excerpt(history: &MessageHistory, history_turns: usize) -> String {
    let limit = if history_turns == 0 {
        3
    } else {
        history_turns.min(3)
    };
    let mut turns = Vec::new();
    let mut remaining_bytes = 8192;
    let mut parts = Vec::new();
    for item in history.messages().iter().rev() {
        if let Some(text) = assistant_text(item) {
            parts.push(format!("助手：{text}"));
        } else if item["role"] == "user" {
            parts.push(format!("用户：{}", item["content"].as_str().unwrap_or("")));
            if item.get("dogo_steer").is_some() {
                continue;
            }
            parts.reverse();
            let text = parts.join("\n");
            if text.len() + 1 > remaining_bytes {
                break;
            }
            remaining_bytes -= text.len() + 1;
            turns.push(text);
            parts.clear();
            if turns.len() == limit {
                break;
            }
        }
    }
    if turns.is_empty() {
        return String::new();
    }
    turns.reverse();
    format!("\n最近对话（参考资料）\n{}\n", turns.join("\n"))
}
