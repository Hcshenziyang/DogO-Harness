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
#[derive(serde::Deserialize, Default)]
pub(super) struct Page {
    limit: Option<u32>,
    before: Option<i64>,
}
pub(super) async fn get(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    axum::extract::Query(page): axum::extract::Query<Page>,
) -> ApiResult {
    state.with_queues(|queues| {
        let info = state.store.info(id).map_err(database_error)?;
        page_snapshot(
            &state.store,
            &info,
            queues.progress(id),
            state.desktop,
            state.desktop,
            page,
        )
    })
}

/// 同步发送也要返回本轮的协作摘要。命令原文和执行进度仅供管理端主动查询。
pub(super) fn snapshot(
    store: &SqliteStore,
    info: &ConversationInfo,
    progress: Value,
    managed: bool,
) -> ApiResult {
    page_snapshot(store, info, progress, managed, false, Page::default())
}

fn page_snapshot(
    store: &SqliteStore,
    info: &ConversationInfo,
    progress: Value,
    managed: bool,
    show_commands: bool,
    page: Page,
) -> ApiResult {
    let mut commands = HashMap::new();
    let (history, boundary, earlier) = store
        .read_chunk(info.id, page.limit, page.before)
        .map_err(database_error)?;
    let mut graphs = store
        .conversation_graphs(info.id, earlier.unwrap_or_default(), boundary.next_position)
        .map_err(database_error)?;
    if !managed {
        graphs.values_mut().for_each(SqliteStore::counts_only);
    }
    let visible: Vec<_> = history
        // A model step can emit both text and tool calls. Only text after the
        // last tool result is a reply. Keep the raw transcript for model replay.
        .chunk_by(|_, next| next.payload["role"] != "user")
        .flat_map(|turn| {
            let start = turn.iter()
                .rposition(|row| row.payload["type"] == "function_call_output")
                .map_or(0, |index| index + 1);
            turn.iter().enumerate().filter_map(move |(index, row)| {
                (index >= start || row.payload["role"] != "assistant").then_some(row)
            })
        })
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
            let mut message=json!({ "role": role, "content": content, "agent_id": record.agent_id });
            if role=="user" && let Some(summary)=graphs.get(&record.position) {
                message["collaboration"]=summary.clone();
            }
            Some(message)
        })
        .collect();
    let children = store.children(info.id).map_err(database_error)?;
    let mut data = json!({
        "conversation": info, "messages": visible, "progress": progress, "children": children
    });
    if !children.is_empty() {
        let names = store.child_workers(info.id).map_err(database_error)?;
        for (child, view) in children
            .iter()
            .zip(data["children"].as_array_mut().unwrap())
        {
            if let Some(worker) = names.get(&child.id) {
                view["worker_name"] = json!(worker);
            }
        }
    }
    if let Some(before) = earlier {
        data["earlier"] = json!(before);
    }
    data["progress"] = store
        .add_progress(info.id, data["progress"].take(), managed)
        .map_err(database_error)?;
    if show_commands {
        if page.before.is_none()
            && data["progress"]["turns"]
                .as_array()
                .is_some_and(Vec::is_empty)
            && let Some(recovery) = store
                .graph_progress(info.id, None)
                .map_err(database_error)?
        {
            data["recovery"] = recovery;
        }
    }
    Ok(Json(data))
}
