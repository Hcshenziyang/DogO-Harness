use serde::Serialize;
use serde_json::json;

// ******************************** 会话与消息记录 ********************************

/// Responses 协议中的一项记录，例如用户消息、模型发起的工具调用或工具结果。
pub(crate) type Message = serde_json::Value;

/// 会话列表需要的标识和标题。
#[derive(Serialize)]
pub(crate) struct ConversationInfo {
    pub(crate) id: i64,
    pub(crate) agent_id: i64,
    pub(crate) title: String,
}

/// 一段会话的助手设置和按时间排列的完整消息记录。
pub(crate) struct Conversation {
    pub(crate) info: ConversationInfo,
    pub(crate) agent: crate::agent::AgentSettings,
    messages: Vec<Message>,
}

impl Conversation {
    pub(crate) fn new(
        info: ConversationInfo,
        agent: crate::agent::AgentSettings,
        messages: Vec<Message>,
    ) -> Self {
        Self {
            info,
            agent,
            messages,
        }
    }

    /// 按对话顺序返回提交给模型的完整输入，包括工具调用和结果。
    pub(crate) fn messages(&self) -> &[Message] {
        &self.messages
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
