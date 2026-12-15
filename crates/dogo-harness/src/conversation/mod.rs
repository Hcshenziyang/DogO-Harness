mod window;
use serde_json::json;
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
        executor_agent_id: i64,
        scope: String,
        mode: crate::agent::HistoryMode,
    ) -> rusqlite::Result<(Conversation, SaveCheckpoint)> {
        let info = store.info(id)?;
        let project = info.project_id.map(|id| store.project(id)).transpose()?;
        let (history, mut checkpoint) = store.read_messages(id)?;
        let conversation =
            Conversation::for_executor(info, project, history, executor_agent_id, &scope, mode);
        checkpoint.bind(scope, conversation.history.messages().len());
        Ok((conversation, checkpoint))
    }

    /// Never carry provider-specific or hidden tool records across an execution boundary.
    pub(crate) fn for_executor(
        info: ConversationInfo,
        project: Option<crate::project::Project>,
        history: Vec<AttributedMessage>,
        executor_agent_id: i64,
        scope: &str,
        mode: crate::agent::HistoryMode,
    ) -> Self {
        use crate::agent::HistoryMode;
        let mut messages = Vec::new();
        if mode != HistoryMode::Current {
            for record in history {
                let item = record.payload;
                if mode == HistoryMode::Same
                    && record.agent_id == executor_agent_id
                    && record.scope.as_deref() == Some(scope)
                {
                    messages.push(item);
                } else if item["role"] == "user" {
                    messages
                        .push(json!({"type":"message","role":"user","content":item["content"]}));
                } else if let Some(text) = assistant_text(&item) {
                    messages.push(json!({"type":"message","role":"assistant","content":text}));
                }
            }
        }
        Self {
            info,
            project,
            history: messages.into(),
        }
    }
}

/// Workflow sharing is opt-in. Include only complete public text from the end.
pub(crate) fn visible_excerpt(history: &MessageHistory, history_turns: usize) -> String {
    let limit = if history_turns == 0 {
        3
    } else {
        history_turns.min(3)
    };
    let mut turns = Vec::new();
    let mut budget = 8192;
    let mut parts = Vec::new();
    for item in history.messages().iter().rev() {
        if let Some(text) = assistant_text(item) {
            parts.push(format!("助手：{text}"));
        } else if item["role"] == "user" {
            parts.push(format!("用户：{}", item["content"].as_str().unwrap_or("")));
            parts.reverse();
            let text = parts.join("\n");
            if text.len() + 1 > budget {
                break;
            }
            budget -= text.len() + 1;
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
