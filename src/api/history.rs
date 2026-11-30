use super::{ApiResult, AppState, database_error};
use crate::conversation::{ConversationInfo, Message, assistant_text};
use axum::{
    Json,
    extract::{Path, State},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// 在同一次加锁期间读取已保存的消息和队列进度。
pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.with_queues(|queues| {
        let (conversation, _) = state.store.load(id).map_err(database_error)?;
        Ok(Json(snapshot(
            &conversation.info,
            conversation.messages(),
            queues.progress(id),
        )))
    })
}

/// 历史查询与同步发送共用同一种返回格式，页面只展示用户和助手的正文。
pub(super) fn snapshot(info: &ConversationInfo, messages: &[Message], progress: Value) -> Value {
    let visible: Vec<_> = messages
        .iter()
        .filter_map(|message| {
            let role = message["role"].as_str()?;
            let content = match role {
                "user" => message["content"].as_str()?.to_owned(),
                "assistant" => assistant_text(message)?,
                _ => return None,
            };
            Some(json!({ "role": role, "content": content }))
        })
        .collect();
    json!({ "conversation": info, "messages": visible, "progress": progress })
}
