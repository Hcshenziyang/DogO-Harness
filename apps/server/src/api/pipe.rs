//! 私有 stdio 会话。带编号的请求可乱序完成，未编号的脚本仍逐行收发。
mod frame;
mod schedule;

use super::AppState;
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::Request,
};
use frame::{Envelope, Frame, error, write_frame};
use schedule::{Lane, Schedule};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{error::Error, io, path::PathBuf, sync::Arc, time::Instant};
use tokio::task::JoinSet;
use tower::ServiceExt;

/// 成功路径直接透传 Axum 已序列化的 JSON。非 JSON 错误不允许带换行破坏分帧。
async fn dispatch(app: Router, request: Envelope, diagnostics: bool) -> Bytes {
    let id = request.request_id;
    let limit = request.response_limit();
    let body: Box<str> = request.body.into();
    let Ok(request) = Request::builder()
        .method(request.method.as_str())
        .uri(format!("/api/{}", request.path))
        .header("content-type", "application/json")
        .body(Body::from(String::from(body)))
    else {
        return error("无效的请求方法或地址");
    };
    let response = app.oneshot(request).await.unwrap();
    if diagnostics && let Some(encoding) = response.extensions().get::<super::encoding::Timing>() {
        eprintln!(
            "DOGO_ENCODE id={} serialize_us={}",
            id.unwrap_or_default(),
            encoding.0.as_micros()
        );
    }
    let status = response.status();
    let Ok(data) = to_bytes(response.into_body(), limit).await else {
        return error("响应过大或读取失败，请缩小查询范围或分批加载");
    };
    if !status.is_success() {
        let message = serde_json::from_slice::<Value>(&data)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| {
                format!(
                    "{status} {}",
                    String::from_utf8_lossy(&data[..data.len().min(4096)])
                )
            });
        return error(message);
    }
    if data.is_empty() {
        return Bytes::from_static(b"{}");
    }
    if data.contains(&b'\n') {
        return error("本地接口返回了非单行数据");
    }
    data
}

pub(super) struct Restore {
    pub path: PathBuf,
    id: Option<u64>,
}

impl Restore {
    pub fn reply(self, result: Result<PathBuf, Box<dyn Error>>) -> io::Result<()> {
        let data = match result {
            Ok(path) => json!({"directory":path}).to_string().into(),
            Err(e) => error(e),
        };
        write_frame(self.id, &data)
    }
}

#[derive(Deserialize)]
struct Maintenance {
    directory: PathBuf,
    #[serde(default)]
    confirm: bool,
}

fn maintenance(state: &AppState, request: Envelope) -> Result<Outcome, Box<dyn Error>> {
    let input: Maintenance = serde_json::from_str(request.body.get())?;
    if !input.directory.is_absolute() {
        return Err("请选择绝对路径".into());
    }
    if request.route() == "local-data/restore" {
        if !input.confirm {
            return Err("恢复前需要确认".into());
        }
        state.runs.with_maintenance(true, || ())?;
        return Ok(Outcome::Restore(input.directory));
    }
    let path = state
        .runs
        .with_maintenance(false, || state.store.backup_local(&input.directory))??;
    Ok(Outcome::Reply(json!({"directory":path}).to_string().into()))
}

enum Outcome {
    Reply(Bytes),
    Restore(PathBuf),
}

struct Completed {
    id: Option<u64>,
    lane: Lane,
    received: Instant,
    started: Instant,
    outcome: Outcome,
}

impl Completed {
    fn send(self, diagnostics: bool) -> io::Result<Option<Restore>> {
        let data = match self.outcome {
            Outcome::Restore(path) => return Ok(Some(Restore { path, id: self.id })),
            Outcome::Reply(data) => data,
        };
        let ready = Instant::now();
        write_frame(self.id, &data)?;
        if diagnostics {
            eprintln!(
                "DOGO_API id={} lane={:?} queue_us={} work_us={} write_us={} bytes={} tasks={}",
                self.id.unwrap_or_default(),
                self.lane,
                (self.started - self.received).as_micros(),
                (ready - self.started).as_micros(),
                ready.elapsed().as_micros(),
                data.len(),
                tokio::runtime::Handle::current()
                    .metrics()
                    .num_alive_tasks()
            );
        }
        Ok(None)
    }
}

/// 只在这里接收、登记、完成请求。维护与普通请求相互排斥，绝不在恢复期间接入新工作。
async fn session(
    app: Router,
    state: &Arc<AppState>,
    tasks: &mut JoinSet<Completed>,
) -> Result<Option<Restore>, Box<dyn Error>> {
    let mut input = frame::input();
    let mut schedule = Schedule::new();
    let diagnostics = std::env::var("DOGO_DIAGNOSTICS").as_deref() == Ok("1");
    let mut exclusive: Option<(Envelope, Instant)> = None;
    loop {
        // 先让已受理的短请求完成，避免侧栏刷新与用户点备份相撞。慢调用在准入时直接报忙。
        if tasks.is_empty()
            && let Some((request, received)) = exclusive.take()
        {
            let lane = Lane::Maintenance;
            let id = request.request_id;
            let state = state.clone();
            tasks.spawn(async move {
                let started = Instant::now();
                let outcome = tokio::task::block_in_place(|| {
                    maintenance(&state, request).unwrap_or_else(|e| Outcome::Reply(error(e)))
                });
                Completed {
                    id,
                    lane,
                    received,
                    started,
                    outcome,
                }
            });
            continue;
        }
        let frame = tokio::select! {
            biased;
            Some(done) = tasks.join_next(), if !tasks.is_empty() => {
                let done = done?;
                schedule.finish(done.id);
                if let Some(restore) = done.send(diagnostics)? {
                    return Ok(Some(restore));
                }
                continue;
            }
            frame = input.recv(), if !schedule.serial() => frame.transpose()?,
        };
        let (request, received, bytes) = match frame {
            None => return Ok(None),
            Some(Frame::Invalid(id, message)) => {
                write_frame(id, &error(message))?;
                continue;
            }
            Some(Frame::Cancel(id)) => {
                schedule.cancel(id);
                continue;
            }
            Some(Frame::Request(request, received, bytes)) => (request, received, bytes),
        };
        let id = request.request_id;
        let lane = Lane::for_request(&request);
        let cancel = match schedule.accept(id, lane, bytes) {
            Ok(cancel) => cancel,
            Err(message) => {
                write_frame(id, &error(message))?;
                continue;
            }
        };
        if lane == Lane::Maintenance {
            exclusive = Some((request, received));
            continue;
        }
        // 任务编号在当前管道内唯一。结果通过同一编号主动推送，关闭窗口即可取消，无需轮询。
        if lane == Lane::Slow
            && request.background
            && let Some(id) = id
        {
            frame::accepted(id)?;
        }
        let app = app.clone();
        let pool = schedule.pool(lane);
        let deadline = received + lane.timeout(request.timeout_ms);
        tasks.spawn(async move {
            let mut started = None;
            let work = async {
                let _slot = pool.acquire().await.expect("管道并发池不会提前关闭");
                started = Some(Instant::now());
                dispatch(app, request, diagnostics).await
            };
            let data = tokio::select! {
                biased;
                _ = cancel.cancelled() => error("本地请求已取消"),
                _ = tokio::time::sleep_until(deadline.into()) => error("本地请求超时，请先核对操作结果"),
                result = work => result,
            };
            Completed {
                id, lane, received, started: started.unwrap_or_else(Instant::now),
                outcome: Outcome::Reply(data),
            }
        });
    }
}

pub(super) async fn serve(
    app: Router,
    state: &Arc<AppState>,
) -> Result<Option<Restore>, Box<dyn Error>> {
    let mut tasks = JoinSet::new();
    let result = session(app, state, &mut tasks).await;
    // 先关闭运行队列，避免回收路由和插件期间启动下一轮。已进入阻塞区的备份会先完成。
    state.runs.begin_shutdown();
    tasks.shutdown().await;
    result
}
