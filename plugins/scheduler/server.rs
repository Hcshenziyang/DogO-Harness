//! 计划的准入、触发和撤销由插件管理。实际执行仍走宿主的授权、去重和队列。
use crate::api::{ApiError, AppState, run_error};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Extension, Json,
    extract::Path,
    routing::{delete, post},
};
use dogo_harness::runs::{RunError, RunRequest, RunResult, RunService};
use dogo_storage::{SqliteStore, workspace};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub const SPEC: PluginSpec = PluginSpec {
    id: "scheduler",
    depends_on: &[],
    install,
};

struct Scheduler {
    runs: Arc<RunService>,
    store: SqliteStore,
    // 删除计划与一次轮询互斥，不能在删除返回后才提交旧任务。
    job_lock: Mutex<()>,
}

fn install(
    state: &Arc<AppState>,
    host: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    if !state.features.scheduler {
        return Err("功能 scheduler 已关闭，请启用后重启服务".into());
    }
    let scheduler = Arc::new(Scheduler {
        runs: state.runs.clone(),
        store: state.with_store(Clone::clone),
        job_lock: Mutex::new(()),
    });
    // 监听请求之前处理完过期项，避免将刚创建的任务误判为过期。
    tokio::task::block_in_place(|| scheduler.rearm_overdue())?;
    host.tasks
        .push(tokio::spawn(scheduler.clone().run(host.shutdown.clone())));
    Ok(PluginRouter::new()
        .route("/api/tasks", post(add))
        .route("/api/tasks/{job}", delete(remove))
        .layer(Extension(scheduler)))
}

async fn add(
    Extension(scheduler): Extension<Arc<Scheduler>>,
    Json(spec): Json<JobSpec>,
) -> Result<Json<Value>, ApiError> {
    let id = scheduler.schedule(spec).map_err(run_error)?;
    Ok(Json(json!({"id": id})))
}

async fn remove(
    Extension(scheduler): Extension<Arc<Scheduler>>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    scheduler.unschedule(id).await.map_err(run_error)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct JobSpec {
    chat: i64,
    message: String,
    agent_id: i64,
    workspace_id: Option<i64>,
    #[serde(default)]
    workflow: bool,
    #[serde(default)]
    start: i64,
    #[serde(default)]
    repeat: i64,
    #[serde(default)]
    watch: String,
}

impl JobSpec {
    fn signature(&self, state: &Scheduler) -> Result<Option<String>, RunError> {
        if self.watch.is_empty() {
            return Ok(None);
        }
        let bad = |e: &str| RunError::Invalid(e.into());
        let project = state.store.info(self.chat)?.project_id;
        if !state.store.tool_policy(self.agent_id)?.read_file {
            return Err(bad("助手没有文件读取权限"));
        }
        let space = state
            .store
            .available_workspaces(project)?
            .into_iter()
            .find(|s| Some(s.id) == self.workspace_id)
            .ok_or_else(|| bad("请选择所属目录"))?;
        let body = workspace::read(&space.root, &self.watch)
            .map_err(|_| bad("请选择目录内可读取的普通文本文件"))?;
        Ok(Some(format!("{:?}", digest(&SHA256, body.as_bytes()))))
    }
}
impl Scheduler {
    fn schedule(&self, mut spec: JobSpec) -> RunResult<i64> {
        if spec.workflow {
            self.runs.require_workflow()?;
        }
        tokio::task::block_in_place(|| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let chat = self.store.info(spec.chat)?;
            self.store.agent(spec.agent_id).map_err(RunError::agent)?;
            if chat.parent_conversation_id.is_some()
                || spec.message.trim().is_empty()
                || spec.message.len() > 24000
                || (spec.repeat != 0 && !(60..=31536000).contains(&spec.repeat))
                || spec.start > now + 315360000
                || (!spec.watch.is_empty() && spec.repeat != 0)
            {
                return Err(RunError::Invalid(
                    "仅主会话可创建任务，重复至少间隔一分钟，文件触发与定时重复互斥".into(),
                ));
            }

            spec.workspace_id =
                self.runs
                    .resolve_workspace(chat.project_id, spec.workspace_id, true)?;
            let signature = spec.signature(self)?;
            Ok(self
                .store
                .schedule(spec.chat, json!(spec), spec.start.max(now), signature)?)
        })
    }

    async fn unschedule(&self, id: i64) -> RunResult<()> {
        let _guard = self.job_lock.lock().await;
        if !self.store.unschedule(id)? {
            return Err(RunError::Missing("计划不存在".into()));
        }
        Ok(())
    }

    async fn run(self: Arc<Self>, shutdown: CancellationToken) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(750)) => {
                    let _guard = self.job_lock.lock().await;
                    if let Err(e) = tokio::task::block_in_place(|| self.tick()) {
                        eprintln!("调度任务失败 {e}");
                    }
                }
            }
        }
    }

    /// 不追补停机期间的工作。保留周期相位，文件监视从当前内容重新开始。
    fn rearm_overdue(&self) -> rusqlite::Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        for job in self.store.due_jobs(true)? {
            let Ok(spec) = serde_json::from_value::<JobSpec>(job.spec.clone()) else {
                self.store
                    .advance(&job, 0, None, None, Some("无法读取任务配置"))?;
                continue;
            };
            if !spec.watch.is_empty() {
                match spec.signature(self) {
                    Ok(signature) => {
                        self.store
                            .advance(&job, 2, signature.as_deref(), None, None)?
                    }
                    Err(e) => self
                        .store
                        .advance(&job, 30, None, None, Some(&e.to_string()))?,
                }
            } else if spec.repeat > 0 {
                let delay = spec.repeat - (now - job.due).rem_euclid(spec.repeat);
                self.store.advance(&job, delay, None, None, None)?;
            } else {
                self.store
                    .advance(&job, 0, None, None, Some("一次性计划已过期，未自动补跑"))?;
            }
        }
        Ok(())
    }

    fn tick(self: &Arc<Self>) -> rusqlite::Result<()> {
        for job in self.store.due_jobs(false)? {
            let Ok(spec) = serde_json::from_value::<JobSpec>(job.spec.clone()) else {
                self.store
                    .advance(&job, 0, None, None, Some("无法读取任务配置"))?;
                continue;
            };
            let signature = match spec.signature(self) {
                Err(error) => {
                    self.store
                        .advance(&job, 30, None, None, Some(&error.to_string()))?;
                    continue;
                }
                Ok(v) => v,
            };
            if signature.is_some() && signature == job.signature {
                self.store.advance(&job, 2, None, None, None)?;
                continue;
            }
            let mut input = RunRequest::new(spec.message)
                .request_id(format!("schedule-{}-{}", job.id, job.generation))
                .agent_id(spec.agent_id)
                .workflow(spec.workflow);
            if let Some(workspace_id) = spec.workspace_id {
                input = input.workspace_id(workspace_id);
            }
            match self.runs.run(job.chat, input) {
                Ok(run) => {
                    let run_id = run.id();
                    drop(run);
                    self.store.advance(
                        &job,
                        if signature.is_some() { 2 } else { spec.repeat },
                        signature.as_deref(),
                        Some(run_id),
                        None,
                    )?
                }
                Err(error) => self.store.advance(
                    &job,
                    if matches!(error, RunError::Full) {
                        5
                    } else {
                        0
                    },
                    None,
                    None,
                    Some(&error.to_string()),
                )?,
            }
        }
        Ok(())
    }
}
