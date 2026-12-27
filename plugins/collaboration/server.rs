//! 协作室插件。自由讨论仅在用户选定的席位、权限和轮数内按需投递。
mod free;
mod projects;
mod prompt;
mod records;
use super::{PluginHost, PluginRouter, PluginSpec};
use crate::api::{ApiResult, api_error, run_error};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use dogo_harness::runs::{ConversationPort, TextReply};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(super) const SPEC: PluginSpec = PluginSpec {
    id: "collaboration",
    depends_on: &[],
    install: Some(install),
    compression: None,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    id: String,
    round: usize,
    answer: usize,
}

struct Job {
    chat: i64,
    slot: (i64, usize, usize),
    exchange: Option<(usize, usize)>,
    cancel: CancellationToken,
    partial: Mutex<String>,
    result: Mutex<Option<(Instant, Result<TextReply, String>)>>,
}

struct Room {
    port: ConversationPort,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
    projects: projects::Scheduler,
    shutdown: CancellationToken,
    tasks: TaskTracker,
}

fn install(host: &mut PluginHost) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    let room = Arc::new(Room {
        port: host.conversations.clone(),
        jobs: Mutex::default(),
        projects: projects::Scheduler::default(),
        shutdown: host.shutdown.child_token(),
        tasks: TaskTracker::new(),
    });
    host.tasks.push(tokio::spawn(projects::drive(room.clone())));
    let guard = room.clone();
    host.tasks.push(tokio::spawn(async move {
        guard.shutdown.cancelled().await;
        guard.tasks.close();
        guard.tasks.wait().await;
    }));
    Ok(projects::routes()
        .route(
            "/api/plugins/collaboration/sessions/{chat}",
            get(records::list),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/rooms/{key}",
            get(records::load).put(records::save),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/rooms/{key}/turns",
            post(start),
        )
        .route(
            "/api/plugins/collaboration/sessions/{chat}/turns/{id}",
            get(read).delete(stop),
        )
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(room))
}

/// 管道是串行的，提交只返回回执。等待推理期间不占着桌面请求。
async fn start(
    State(room): State<Arc<Room>>,
    Path((chat, key)): Path<(i64, String)>,
    Json(input): Json<Submission>,
) -> ApiResult {
    if !records::is_id(&input.id) {
        return Err(api_error(StatusCode::BAD_REQUEST, "协作请求编号无效"));
    }
    let saved = room.port.record(chat, &key).map_err(run_error)?;
    let record: Value = serde_json::from_str(&saved.body)
        .map_err(|_| api_error(StatusCode::CONFLICT, "无法读取讨论记录"))?;
    let prompt = prompt::Prompt::build(&record, input.round, input.answer)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    let slot = (saved.id, input.round, input.answer);
    let mut jobs = room.jobs.lock().unwrap();
    // 已领取的结果由客户端显式释放。异常断开的客户端也不能无限堆积结果。
    jobs.retain(|_, job| {
        job.result
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() < Duration::from_secs(600))
    });
    if jobs.contains_key(&input.id) || jobs.values().any(|j| j.slot == slot) {
        return Err(api_error(StatusCode::CONFLICT, "协作请求已经存在"));
    }
    if jobs.len() >= 32
        || jobs
            .values()
            .filter(|j| j.result.lock().unwrap().is_none())
            .count()
            >= 4
    {
        return Err(api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "已有多位成员在作答，稍后可单独重试",
        ));
    }
    let job = Arc::new(Job {
        chat,
        slot,
        exchange: prompt.exchange,
        cancel: room.shutdown.child_token(),
        partial: Mutex::default(),
        result: Mutex::default(),
    });
    let id = input.id.clone();
    jobs.insert(id.clone(), job.clone());
    let port = room.port.clone();
    room.tasks.spawn(async move {
        let answer = tokio::select! {
            biased;
            _ = job.cancel.cancelled() => return,
            value = tokio::time::timeout(Duration::from_secs(600), prompt.run(&port, &job, slot.0)) =>
                value.unwrap_or_else(|_| Err("等待模型超时，可以只重试这位成员".into())),
        };
        *job.result.lock().unwrap() = Some((Instant::now(), answer));
    });
    Ok(Json(json!({"id":id})))
}

async fn read(State(room): State<Arc<Room>>, Path((chat, id)): Path<(i64, String)>) -> ApiResult {
    let job = room
        .jobs
        .lock()
        .unwrap()
        .get(&id)
        .filter(|job| job.chat == chat)
        .cloned()
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "本次协作请求已结束或本地服务已重启"))?;
    let result = job.result.lock().unwrap();
    Ok(Json(match result.as_ref().map(|(_, result)| result) {
        Some(Ok(reply)) => {
            if let Some((seat, count)) = job.exchange {
                let speech = free::speech(&reply.text, seat, count);
                json!({"state":"done","text":speech.text,"usage":reply.usage,
                    "addressedTo":speech.to,"passed":speech.passed})
            } else {
                json!({"state":"done","text":reply.text,"usage":reply.usage})
            }
        }
        Some(Err(e)) => json!({"state":"failed","reason":e,"text":*job.partial.lock().unwrap()}),
        None => json!({"state":"running","text":*job.partial.lock().unwrap()}),
    }))
}

async fn stop(State(room): State<Arc<Room>>, Path((chat, id)): Path<(i64, String)>) -> ApiResult {
    let mut jobs = room.jobs.lock().unwrap();
    if let Some(job) = jobs.get(&id).filter(|j| j.chat == chat) {
        job.cancel.cancel();
        jobs.remove(&id);
    }
    Ok(Json(json!({})))
}
