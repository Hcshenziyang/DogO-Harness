use super::{ApiResult, AppState, database_error};
use crate::{
    conversation::{ConversationInfo, assistant_text},
    store::SqliteStore,
};
use axum::{
    Json,
    extract::{Path, State},
};
use serde_json::{Value, json};
use std::sync::Arc;

/// 在同一次加锁期间读取已保存的消息和队列进度。
pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.with_queues(|queues| {
        let info = state.store.info(id).map_err(database_error)?;
        snapshot(&state.store, &info, queues.progress(id))
    })
}

/// 展示本轮的实际执行者；工具调用、结果和私有参数留在模型的对话记录里。
pub(super) fn snapshot(store: &SqliteStore, info: &ConversationInfo, progress: Value) -> ApiResult {
    let (history, _) = store.read_messages(info.id).map_err(database_error)?;
    let visible: Vec<_> = history
        .into_iter()
        .filter_map(|record| {
            let role = record.payload["role"].as_str()?;
            let content = match role {
                "user" => record.payload["content"].as_str()?.to_owned(),
                "assistant" => assistant_text(&record.payload)?,
                _ => return None,
            };
            Some(json!({ "role": role, "content": content, "agent_id": record.agent_id }))
        })
        .collect();
    let children = store.children(info.id).map_err(database_error)?;
    Ok(Json(json!({
        "conversation": info, "messages": visible, "progress": progress, "children": children
    })))
}
