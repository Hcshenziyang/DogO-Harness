//! 讨论以原会话为归属。新讨论固定用户勾选的公开文字，后续不因会话增长而悄悄多发内容。
use super::{Room, free};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use dogo_plugin_api::{ApiResult, api_error, run_error};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn is_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub(super) fn excerpts(room: &Room, chat: i64) -> Result<Vec<Value>, dogo_plugin_api::ApiError> {
    let mut rows = room.port.recent_text(chat, 4).map_err(run_error)?;
    rows.drain(..rows.len().saturating_sub(8));
    for row in &mut rows {
        let content = row["content"].as_str().unwrap_or_default();
        if content.chars().count() > 3000 {
            row["content"] = json!(format!(
                "{}…[已节选]",
                content.chars().take(3000).collect::<String>()
            ));
        }
    }
    Ok(rows)
}

pub(super) async fn list(State(room): State<Arc<Room>>, Path(chat): Path<i64>) -> ApiResult {
    let rooms = room.port.records(chat).map_err(run_error)?;
    Ok(Json(
        json!({"rooms":rooms, "context":excerpts(&room, chat)?}),
    ))
}

pub(super) async fn load(
    State(room): State<Arc<Room>>,
    Path((chat, key)): Path<(i64, String)>,
) -> ApiResult {
    let record = room.port.record(chat, &key).map_err(run_error)?;
    let data: Value = serde_json::from_str(&record.body)
        .map_err(|_| api_error(StatusCode::CONFLICT, "无法读取讨论记录"))?;
    Ok(Json(json!({"revision":record.revision,"record":data})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Save {
    revision: i64,
    record: Value,
}

pub(super) async fn save(
    State(room): State<Arc<Room>>,
    Path((chat, key)): Path<(i64, String)>,
    Json(input): Json<Save>,
) -> ApiResult {
    let Save { revision, record } = input;
    let bad = || api_error(StatusCode::BAD_REQUEST, "讨论格式或所属会话不正确");
    let members = record["members"].as_array().ok_or_else(bad)?;
    let rounds = record["rounds"].as_array().ok_or_else(bad)?;
    let context = record["context"].as_array().ok_or_else(bad)?;
    let question = record["rounds"][0]["question"].as_str().ok_or_else(bad)?;
    if !is_id(&key)
        || record["id"] != key
        || record["conversationID"] != chat
        || revision < 0
        || !(2..=4).contains(&members.len())
        || context.len() > 8
        || record
            .get("freeDiscussion")
            .is_some_and(|v| !v.is_boolean())
        || (record["freeDiscussion"] == true
            && (record["mode"] != "discuss" || record["anonymous"] != false))
        || question.trim().is_empty()
        || question.chars().count() > 8000
        || !matches!(
            record["mode"].as_str(),
            Some("discuss" | "compare" | "relay")
        )
        || rounds.iter().any(|turn| {
            turn["answers"]
                .as_array()
                .is_none_or(|a| a.is_empty() || a.len() > members.len())
        })
    {
        return Err(bad());
    }
    let mut saved = Value::Null;
    if revision == 0 {
        if !context.is_empty() {
            let available = excerpts(&room, chat)?;
            let mut remaining = available.iter();
            if context.iter().any(|v| !remaining.any(|item| item == v)) {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "会话内容已变化，请重新选择引用的消息",
                ));
            }
        }
    } else {
        let old = room.port.record(chat, &key).map_err(run_error)?;
        saved = serde_json::from_str(&old.body).map_err(|_| bad())?;
        if ["context", "mode", "members", "order", "freeDiscussion"]
            .iter()
            .any(|&field| saved[field] != record[field])
            || saved["rounds"][0]["question"] != question
        {
            return Err(api_error(
                StatusCode::CONFLICT,
                "讨论成员、议题和原会话引用已固定，请另开讨论",
            ));
        }
    }
    // 历史发言原样保留。新增或修改的回应必须与本次实际点名一致，执行前还会再次校验。
    for (index, turn) in rounds
        .iter()
        .enumerate()
        .filter(|(_, t)| t["step"] == "exchange")
    {
        if saved["rounds"][index] != *turn && !free::allows_exchange(&record, index, turn) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "自由讨论的轮次或收件人无效",
            ));
        }
    }
    let title: String = question
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    let revision = room
        .port
        .save_record(chat, &key, &title, &record.to_string(), revision)
        .map_err(run_error)?;
    // 只有成功写入最新修订后才提示桌面继续，读历史和重放旧修订不触发请求。
    let next = free::regular_next(&record, rounds.len());
    Ok(Json(json!({"revision":revision, "next":next})))
}
