use serde::Serialize;
use serde_json::json;

// ******************************** 会话与消息记录 ********************************

/// Responses 协议中的一项记录，例如用户消息、模型发起的工具调用或工具结果。
pub(crate) type Message = serde_json::Value;

/// 执行者是回合归属信息；传给模型的 Responses 记录只包含 payload。
pub(crate) struct AttributedMessage {
    pub(crate) agent_id: i64,
    pub(crate) payload: Message,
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
    /// 当前执行者能看见公共历史和自己的记忆工具记录。其他助手的私有记忆仍留在存档。
    pub(crate) fn for_executor(
        info: ConversationInfo,
        project: Option<crate::project::Project>,
        history: Vec<AttributedMessage>,
        executor_agent_id: i64,
    ) -> Self {
        let mut messages = Vec::with_capacity(history.len());
        let mut private_calls = std::collections::HashSet::new();
        for record in history {
            let mut message = record.payload;
            if record.agent_id != executor_agent_id {
                match message["type"].as_str() {
                    Some("function_call") if message["name"] == "memory_update" => {
                        if let Some(id) = message["call_id"].as_str() {
                            private_calls.insert(id.to_owned());
                        }
                        message["arguments"] = json!("{}");
                    }
                    Some("function_call_output")
                        if message["call_id"]
                            .as_str()
                            .is_some_and(|id| private_calls.remove(id))
                            && message["output"] != "已保存私有记忆" =>
                    {
                        // 失败详情可能包含无效参数的原文。
                        message["output"] = json!("其他助手的私有记忆操作失败");
                    }
                    _ => {}
                }
            }
            messages.push(message);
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
