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
use std::{collections::HashMap, sync::Arc};

/// 在同一次加锁期间读取已保存的消息和队列进度。
pub(super) async fn get(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.with_queues(|queues| {
        let info = state.store.info(id).map_err(database_error)?;
        snapshot(&state.store, &info, queues.progress(id), state.desktop)
    })
}

/// 桌面会话可核对命令和真实输出，其余工具参数不进入展示消息。
pub(super) fn snapshot(
    store: &SqliteStore,
    info: &ConversationInfo,
    progress: Value,
    show_commands: bool,
) -> ApiResult {
    let mut commands = HashMap::new();
    let (history, _) = store.read_messages(info.id).map_err(database_error)?;
    let visible: Vec<_> = history
        .into_iter()
        .filter_map(|record| {
            let item = &record.payload;
            if show_commands {
                match item["type"].as_str() {
                    Some("function_call") if item["name"] == "run_command" => {
                        let args: Value = serde_json::from_str(item["arguments"].as_str()?).ok()?;
                        commands.insert(item["call_id"].as_str()?.to_owned(), args["command"].as_str()?.to_owned());
                        return None;
                    }
                    Some("function_call_output") => {
                        let command = commands.remove(item["call_id"].as_str()?)?;
                        let result: Value = serde_json::from_str(item["output"].as_str()?).ok()?;
                        return Some(json!({
                            "role": "command", "content": command, "agent_id": record.agent_id, "result": result
                        }));
                    }
                    _ => {}
                }
            }
            let role = item["role"].as_str()?;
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
