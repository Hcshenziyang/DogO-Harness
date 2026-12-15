use super::*;
use ring::digest::{SHA256, digest};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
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

impl Spec {
    fn signature(&self, state: &AppState) -> Result<Option<String>, ApiError> {
        if self.watch.is_empty() {
            return Ok(None);
        }
        let bad = |e: &str| api_error(StatusCode::BAD_REQUEST, e);
        let pid = state
            .store
            .info(self.chat)
            .map_err(database_error)?
            .project_id
            .ok_or_else(|| bad("文件事件需要项目"))?;
        if !state
            .store
            .effective_tools(self.agent_id, Some(pid))
            .map_err(database_error)?
            .read_file
        {
            return Err(bad("助手没有项目读取权限"));
        }
        let space = state
            .store
            .project_workspaces(pid)
            .map_err(database_error)?
            .into_iter()
            .find(|s| Some(s.id) == self.workspace_id)
            .ok_or_else(|| bad("请选择所属目录"))?;
        let body = tools::watched_text(&space.root, &self.watch)
            .map_err(|_| bad("请选择目录内可读取的普通文本文件"))?;
        Ok(Some(format!("{:?}", digest(&SHA256, body.as_bytes()))))
    }
}

#[derive(Deserialize)]
pub(super) struct Filter {
    before: Option<i64>,
    status: Option<String>,
    project: Option<i64>,
    chat: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MonitorQuery {
    #[serde(default)]
    section: crate::store::MonitorSection,
    before: Option<i64>,
}

pub(super) async fn monitor(
    State(state): State<Arc<AppState>>,
    Query(query): Query<MonitorQuery>,
) -> ApiResult {
    let mut data = state
        .with_store(|s| s.monitor(query.section, query.before))
        .map_err(database_error)?;
    data["slots"] = json!(state.with_queues(|q| q.slots));
    Ok(Json(data))
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<Filter>,
) -> ApiResult {
    let mut data = state
        .with_store(|s| {
            s.dashboard(
                query.before,
                query.status.as_deref(),
                query.project,
                query.chat,
            )
        })
        .map_err(database_error)?;
    data["allocation"] = json!(state.store.allocations().map_err(database_error)?);
    data["slots"] = json!(state.with_queues(|q| q.slots));
    Ok(Json(data))
}

#[derive(Deserialize)]
pub(super) struct Allocation {
    project: i64,
    slots: usize,
    priority: u8,
}
pub(super) async fn allocate(
    State(state): State<Arc<AppState>>,
    Json(input): Json<Allocation>,
) -> ApiResult {
    state.store.project(input.project).map_err(database_error)?;
    state.with_queues(|q| {
        if input.slots == 0 || input.slots > q.slots || input.priority > 5 {
            return Err(api_error(StatusCode::BAD_REQUEST, "请检查项目槽位及优先级"));
        }
        state
            .store
            .allocate(input.project, input.slots, input.priority)
            .map_err(database_error)?;
        q.rules.insert(input.project, (input.slots, input.priority));
        Ok(())
    })?;
    state.dispatch();
    Ok(Json(json!({})))
}

pub(super) async fn add(
    State(state): State<Arc<AppState>>,
    Json(mut spec): Json<Spec>,
) -> ApiResult {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let chat = state.store.info(spec.chat).map_err(database_error)?;
    state
        .store
        .agent(spec.agent_id)
        .map_err(agents::store_error)?;
    if chat.parent_conversation_id.is_some()
        || spec.message.trim().is_empty()
        || spec.message.len() > 24000
        || (spec.repeat != 0 && !(60..=31536000).contains(&spec.repeat))
        || spec.start > now + 315360000
        || (!spec.watch.is_empty() && spec.repeat != 0)
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "仅主会话可创建任务，重复至少间隔一分钟，文件触发与定时重复互斥",
        ));
    }
    if let Some(project) = chat.project_id {
        let spaces = state
            .store
            .project_workspaces(project)
            .map_err(database_error)?;
        if spec.workspace_id.is_none() && spaces.len() == 1 {
            spec.workspace_id = Some(spaces[0].id)
        }
        if !spaces.is_empty() && !spaces.iter().any(|s| Some(s.id) == spec.workspace_id) {
            return Err(api_error(StatusCode::BAD_REQUEST, "请选择任务工作目录"));
        }
    } else if spec.workspace_id.is_some() {
        return Err(api_error(StatusCode::BAD_REQUEST, "请先选择项目"));
    }
    let signature = state.with_store(|_| spec.signature(&state))?;
    let id = state
        .store
        .schedule(spec.chat, json!(spec), spec.start.max(now), signature)
        .map_err(database_error)?;
    Ok(Json(json!({"id":id})))
}

pub(super) async fn remove(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let _guard = state.job_lock.lock().await;
    if !state.store.unschedule(id).map_err(database_error)? {
        return Err(api_error(StatusCode::NOT_FOUND, "计划不存在"));
    }
    Ok(Json(json!({})))
}

fn tick(state: &Arc<AppState>) -> rusqlite::Result<()> {
    for job in state.store.due_jobs()? {
        let Ok(spec) = serde_json::from_value::<Spec>(job.spec.clone()) else {
            state
                .store
                .advance(&job, 0, None, None, Some("无法读取任务配置"))?;
            continue;
        };
        let signature = match spec.signature(state) {
            Err((_, body)) => {
                state
                    .store
                    .advance(&job, 30, None, None, body.0["error"].as_str())?;
                continue;
            }
            Ok(v) => v,
        };
        if signature.is_some() && signature == job.signature {
            state.store.advance(&job, 2, None, None, None)?;
            continue;
        }
        let input = ChatInput {
            request_id: Some(format!("schedule-{}-{}", job.id, job.generation)),
            message: spec.message,
            agent_id: Some(spec.agent_id),
            workspace_id: spec.workspace_id,
            workflow: spec.workflow,
            inference: None,
        };
        match state.submit(job.chat, input, None, None) {
            Ok(receipt) => state.store.advance(
                &job,
                if signature.is_some() { 2 } else { spec.repeat },
                signature.as_deref(),
                Some(receipt.run_id),
                None,
            )?,
            Err((code, body)) => state.store.advance(
                &job,
                if code == StatusCode::SERVICE_UNAVAILABLE {
                    5
                } else {
                    0
                },
                None,
                None,
                body.0["error"].as_str(),
            )?,
        }
    }
    Ok(())
}

pub(super) async fn scheduler(state: Arc<AppState>) {
    loop {
        tokio::select! {
            _=state.shutdown.cancelled()=>break,
            _=tokio::time::sleep(Duration::from_millis(750))=>{
                let _guard=state.job_lock.lock().await;
                if let Err(e)=tick(&state){eprintln!("调度任务失败 {e}")}
            }
        }
    }
}
