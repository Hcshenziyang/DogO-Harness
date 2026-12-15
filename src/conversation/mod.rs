mod window;
use serde::Serialize;
use serde_json::json;
pub(crate) use window::window;

// ******************************** 会话与消息记录 ********************************

/// Responses 协议中的一项记录，例如用户消息、模型发起的工具调用或工具结果。
pub(crate) type Message = serde_json::Value;

/// 执行者是回合归属信息；传给模型的 Responses 记录只包含 payload。
pub(crate) struct AttributedMessage {
    pub(crate) position: i64,
    pub(crate) agent_id: i64,
    pub(crate) payload: Message,
    pub(crate) scope: Option<String>,
}

/// 会话列表需要的标识和标题。
#[derive(Serialize)]
pub(crate) struct ConversationInfo {
    pub(crate) id: i64,
    pub(crate) default_agent_id: i64,
    pub(crate) project_id: Option<i64>,
    pub(crate) parent_conversation_id: Option<i64>,
    pub(crate) parent_call_id: Option<String>,
    pub(crate) title: String,
}

/// 会话所属项目和共享的消息历史。每次执行使用的助手由本回合单独指定。
pub(crate) struct Conversation {
    pub(crate) info: ConversationInfo,
    pub(crate) project: Option<crate::project::Project>,
    pub(crate) history: MessageHistory,
}

/// 顶级回合与委托任务共用的模型上下文；新委托从空历史开始。
#[derive(Default)]
pub(crate) struct MessageHistory {
    messages: Vec<Message>,
}

impl Conversation {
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
            history: MessageHistory { messages },
        }
    }
}

impl MessageHistory {
    /// 按对话顺序返回提交给模型的完整输入，包括工具调用和结果。
    pub(crate) fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Workflow sharing is opt-in. Include only complete public text from the end.
    pub(crate) fn visible_excerpt(&self, history_turns: usize) -> String {
        let limit = if history_turns == 0 {
            3
        } else {
            history_turns.min(3)
        };
        let mut turns = Vec::new();
        let mut budget = 8192;
        let mut parts = Vec::new();
        for item in self.messages.iter().rev() {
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

    /// 追加开启本回合的用户消息。
    pub(crate) fn add_user(&mut self, text: &str) {
        self.messages
            .push(json!({ "type": "message", "role": "user", "content": text }));
    }

    /// 按模型返回的顺序追加整批输出，保留其中的工具调用请求。
    pub(crate) fn add_output(&mut self, output: Vec<Message>) {
        self.messages.extend(output);
    }

    /// 用模型给出的调用 ID 将工具结果配回原请求。
    pub(crate) fn add_tool_result(&mut self, call_id: &str, content: String) {
        self.messages
            .push(json!({ "type": "function_call_output", "call_id": call_id, "output": content }));
    }
}

/// 提取助手回复。支持纯字符串以及由多段正文或拒答文本组成的内容。
pub(crate) fn assistant_text(item: &Message) -> Option<String> {
    if item["type"] != "message" || item["role"] != "assistant" {
        return None;
    }
    if let Some(text) = item["content"].as_str() {
        return (!text.is_empty()).then(|| text.to_owned());
    }
    let text: String = item["content"]
        .as_array()?
        .iter()
        .filter_map(|part| match part["type"].as_str()? {
            "output_text" => part["text"].as_str(),
            "refusal" => part["refusal"].as_str(),
            _ => None,
        })
        .collect();
    (!text.is_empty()).then_some(text)
}
