use serde::Deserialize;

/// 无损保存模型扩展字段、推理记录与原始调用，便于跨协议回放。
pub type Message = serde_json::Value;

/// 调用参数保留模型给出的 JSON 原文。具体类型由工具定义验证。
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct ToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub status: Option<String>,
}

/// 提取助手回复。支持纯字符串以及由多段正文或拒答文本组成的内容。
pub fn assistant_text(item: &Message) -> Option<String> {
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
