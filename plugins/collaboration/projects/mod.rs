//! 项目任务的服务端入口。计划版本和待处理节点先保存，页面离开后由插件继续投递、收集。
mod actions;
mod plan;
mod scheduler;
use super::{ApiResult, Json, Path, Room, Router, Value, get, json, post, run_error};
use axum::extract::State as App;
use dogo_plugin_api::runs::{
    ConversationPort, RunError, RunResult,
    tasks::{PermissionMode, ProjectScope, TaskAccess, TaskRequest},
};
use plan::*;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

fn bad(reason: impl ToString) -> RunError {
    RunError::Invalid(reason.to_string())
}

#[derive(Default)]
pub(super) struct Scheduler {
    // 只序列化计划更新，不在锁内等待模型、工具或人工决定。
    editing: Mutex<()>,
    wake: Notify,
}

pub(super) fn routes() -> Router<Arc<Room>> {
    Router::new()
        .route(
            "/api/plugins/collaboration/sessions/{chat}/projects",
            get(index).post(start),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/project-preview",
            post(preview),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/projects/{key}",
            get(load).post(update),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/projects/{key}/changes",
            get(changes),
        )
}

async fn index(App(room): App<Arc<Room>>, Path(chat): Path<i64>) -> ApiResult {
    Ok(Json(
        json!({"plans":room.port.project_index(chat).map_err(run_error)?}),
    ))
}

#[derive(Deserialize)]
pub(super) struct Preview {
    workspace: i64,
    lead: i64,
    permission: PermissionMode,
}

async fn preview(
    App(room): App<Arc<Room>>,
    Path(chat): Path<i64>,
    Json(input): Json<Preview>,
) -> ApiResult {
    let scope = tokio::task::block_in_place(|| {
        room.port
            .bind_project(chat, input.workspace, input.lead, input.permission)
    })
    .map_err(run_error)?;
    Ok(Json(json!(scope)))
}

async fn start(
    App(room): App<Arc<Room>>,
    Path(chat): Path<i64>,
    Json(input): Json<Start>,
) -> ApiResult {
    if !input.context.is_empty() {
        let available = super::records::excerpts(&room, chat)?;
        let mut remaining = available.iter();
        if input
            .context
            .iter()
            .any(|item| !remaining.any(|v| v == item))
        {
            return Err(run_error(bad("来源会话已变化，请重新选择引用")));
        }
    }
    let mut plan =
        tokio::task::block_in_place(|| Plan::create(input, &room.port, chat)).map_err(run_error)?;
    plan.save(&room.port).map_err(run_error)?;
    room.projects.wake.notify_one();
    Ok(Json(plan.view(&room.port).map_err(run_error)?))
}

async fn load(App(room): App<Arc<Room>>, Path((chat, key)): Path<(i64, String)>) -> ApiResult {
    let plan = Plan::load(&room.port, chat, &key).map_err(run_error)?;
    Ok(Json(plan.view(&room.port).map_err(run_error)?))
}

async fn changes(App(room): App<Arc<Room>>, Path((chat, key)): Path<(i64, String)>) -> ApiResult {
    let plan = Plan::load(&room.port, chat, &key).map_err(run_error)?;
    let changes = if let Some(v) = &plan.candidate {
        room.port
            .candidate_changes(&plan.scope, &plan.id, v)
            .map_err(run_error)?
    } else {
        json!([])
    };
    Ok(Json(json!({"version":plan.candidate,"changes":changes})))
}

async fn update(
    App(room): App<Arc<Room>>,
    Path((chat, key)): Path<(i64, String)>,
    Json(input): Json<actions::Update>,
) -> ApiResult {
    tokio::task::block_in_place(|| {
        let _lock = room.projects.editing.lock().unwrap();
        let mut plan = Plan::load(&room.port, chat, &key).map_err(run_error)?;
        plan.update(&room.port, input).map_err(run_error)?;
        room.projects.wake.notify_one();
        Ok(Json(plan.view(&room.port).map_err(run_error)?))
    })
}

fn reconcile(room: &Room) -> RunResult<bool> {
    let plans = room.port.pending_plans()?;
    for entry in &plans {
        if room.shutdown.is_cancelled() {
            break;
        }
        let _lock = room.projects.editing.lock().unwrap();
        let owner = entry["owner"].as_i64().ok_or_else(|| bad("缺少来源"))?;
        let key = entry["id"].as_str().ok_or_else(|| bad("缺少任务编号"))?;
        let Ok(mut plan) = Plan::load(&room.port, owner, key) else {
            continue;
        };
        if let Err(e) = plan.tick(&room.port) {
            plan.phase = Phase::Failed;
            plan.issue = Some(e.to_string());
            if let Err(error) = plan.save(&room.port) {
                eprintln!("项目任务对账失败：{error}")
            }
        }
    }
    Ok(!plans.is_empty())
}

pub(super) async fn drive(room: Arc<Room>) {
    loop {
        let pending = tokio::task::block_in_place(|| reconcile(&room)).unwrap_or_else(|e| {
            eprintln!("读取项目任务失败：{e}");
            true
        });
        tokio::select! {
            _=room.shutdown.cancelled()=>break,
            _=room.projects.wake.notified()=>{},
            _=tokio::time::sleep(Duration::from_millis(300)), if pending=>{},
        }
    }
}
