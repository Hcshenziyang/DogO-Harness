//! 原始会话记录。这里不根据助手或模型过滤历史。
use serde::Serialize;
pub type Message = serde_json::Value;
/// 执行者是回合归属信息；传给模型的 Responses 记录只包含 payload。
pub struct AttributedMessage {
    pub position: i64,
    pub agent_id: i64,
    pub payload: Message,
    pub scope: Option<String>,
    /// 只取自本地消息表的外键，不能让模型返回的同名字段指定要读取的断点。
    pub stopped_run: Option<i64>,
}

/// 会话列表需要的标识和标题。
#[derive(Serialize)]
pub struct ConversationInfo {
    pub id: i64,
    pub default_agent_id: i64,
    pub project_id: Option<i64>,
    pub parent_conversation_id: Option<i64>,
    pub parent_call_id: Option<String>,
    pub title: String,
    pub pinned: bool,
    pub archived: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_group: Option<String>,
}

/// 本次执行可见的历史及新内容，写入起点由加载时的 SaveCheckpoint 确定。
pub struct TurnMessages<'a> {
    pub conversation_id: i64,
    pub messages: &'a [Message],
}
