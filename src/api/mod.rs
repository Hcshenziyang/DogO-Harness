//! 网页通过 [`enqueue`] 提交消息，由 [`AppState::run_queue`] 调用 [`agent_loop::TurnRunner::run_conversation`]。
//! 回合结束后，[`TurnQueues::finish`] 处理结果并取下一条消息。

mod access;
mod agents;
mod events;
mod history;
mod jobs;
mod pipe;
mod projects;
mod tool_routes;
mod turns;

use crate::{agent_loop, llm::ModelClient, store::SqliteStore, tools};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    middleware,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{env, error::Error, net::Ipv4Addr, sync::Arc};
use tokio::sync::{Mutex, oneshot};
use tokio_util::task::TaskTracker;
use turns::TurnQueues;

// ******************************** 服务状态与后台任务 ********************************

/// 返回给网页的 HTTP 状态码和 JSON 错误正文。
type ApiError = (StatusCode, Json<Value>);
/// 网页 API 处理器的统一返回类型。
type ApiResult = Result<Json<Value>, ApiError>;

/// 网页请求和后台会话任务共享的模型客户端、队列、任务跟踪器及 MCP 连接。
struct AppState {
    desktop: bool,
    pipe_events: bool,
    shutdown: tokio_util::sync::CancellationToken,
    job_lock: Mutex<()>,
    max_run_steps: usize,
    run_timeout: std::time::Duration,
    default_agent_id: i64,
    model: ModelClient,
    store: SqliteStore,
    queues: Mutex<TurnQueues>,
    workers: TaskTracker,
    tools: tools::AgentToolRegistry,
}

impl AppState {
    /// 独立的 SQLite 操作只获取数据库连接锁。
    fn with_store<T>(&self, operation: impl FnOnce(&SqliteStore) -> T) -> T {
        tokio::task::block_in_place(|| operation(&self.store))
    }

    /// 涉及回合状态的操作在同一把队列锁内完成，模型请求和工具调用在锁外等待。
    fn with_queues<T>(&self, operation: impl FnOnce(&mut TurnQueues) -> T) -> T {
        tokio::task::block_in_place(|| operation(&mut self.queues.blocking_lock()))
    }

    /// 单个会话的后台任务。每次取队首都重新读取已提交的历史，然后执行一个用户回合。
    fn dispatch(self: &Arc<Self>) {
        for (id, work) in self.with_queues(|q| q.claim()) {
            self.workers.spawn(Arc::clone(self).run_queue(id, work));
        }
    }

    async fn run_queue(self: Arc<Self>, id: i64, work: turns::TurnWork) {
        let budget = self.with_store(|s| s.budget(work.run_id));
        let (bonus, used) = budget.as_ref().copied().unwrap_or_default();
        let runner = agent_loop::TurnRunner {
            run_id: work.run_id,
            workspace_id: work.workspace_id,
            workflow: work.workflow.as_ref(),
            cancel: work.cancel.clone(),
            remaining_steps: self
                .max_run_steps
                .saturating_add(bonus)
                .saturating_sub(used)
                .into(),
            bonus,
            used,
            client: &self.model,
            registry: &self.tools,
            store: &self.store,
            partial: &work.partial,
            commands: work.commands.clone(),
        };
        let context = self.with_store(|store| {
            store
                .set_run_status(work.run_id, "running", None)
                .map_err(database_error)?;
            budget.map_err(database_error)?;
            let mut agent = store.agent(work.agent_id).map_err(agents::store_error)?;
            if let Some(inference) = &work.inference {
                agent.settings.model = inference.model.clone();
                agent.settings.preferences.effort = inference.effort.clone();
                agent.settings.preferences.quick = inference.quick;
            }
            let scope = self
                .model
                .history_scope(&agent.settings.model, work.workspace_id);
            let (mut conversation, checkpoint) = store
                .load(
                    id,
                    work.agent_id,
                    scope.clone(),
                    agent.settings.preferences.history_mode,
                )
                .map_err(database_error)?;
            if let Some(project) = conversation.project.as_mut() {
                project.workspace_root = match work.workspace_id {
                    Some(id) => Some(
                        store
                            .project_workspaces(project.id)
                            .map_err(database_error)?
                            .into_iter()
                            .find(|w| w.id == id)
                            .ok_or_else(|| api_error(StatusCode::CONFLICT, "工作空间已解除关联"))?
                            .root,
                    ),
                    None => None,
                };
            }
            if !store
                .open_checkpoint(
                    work.run_id,
                    &scope,
                    checkpoint.next_position,
                    &json!(&work.workflow),
                )
                .map_err(database_error)?
            {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "会话、执行模型、工作目录或协作流程已改变，无法安全恢复",
                ));
            }
            Ok((agent, conversation, checkpoint))
        });
        let result = match context {
            Ok((agent, conversation, checkpoint)) => tokio::select! {
                biased;
                _ = work.cancel.cancelled() => Err(turns::cancelled()),
                result = tokio::time::timeout(if agent.settings.preferences.timeout_seconds==0{self.run_timeout}else{self.run_timeout.min(std::time::Duration::from_secs(agent.settings.preferences.timeout_seconds as u64))}, runner.run_conversation(&agent, conversation, &work.message)) =>
                    result.unwrap_or_else(|_|Err("任务执行超过时间上限".into())).map(|completed| (completed, checkpoint)).map_err(turn_error),
            },
            Err(error) => Err(error),
        };
        self.with_queues(|queues| queues.finish(&self.store, id, result, self.desktop));
        if self.pipe_events {
            eprintln!("DOGO_EVENT {id}")
        }
        self.dispatch();
    }

    /// 两种提交入口共用同一条 FIFO。只有原本为空的队列需要启动后台任务。
    fn submit(
        self: &Arc<Self>,
        id: i64,
        input: ChatInput,
        reply: Option<oneshot::Sender<ApiResult>>,
        resume: Option<(i64, Resume)>,
    ) -> Result<Receipt, ApiError> {
        let request = json!(&input);
        let message = input.message.trim();
        if message.is_empty() {
            return Err(api_error(StatusCode::BAD_REQUEST, "请输入消息"));
        }
        let receipt = self.with_queues(|queues| {
            if resume.is_none()
                && let Some(key) = input.request_id.as_deref()
            {
                if key.is_empty()
                    || key.len() > 128
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
                {
                    return Err(api_error(StatusCode::BAD_REQUEST, "请求 ID 无效"));
                }
                if let Some((run_id, old)) =
                    self.store.admission(id, key).map_err(database_error)?
                {
                    if old != request {
                        return Err(api_error(StatusCode::CONFLICT, "请求 ID 已用于其他内容"));
                    }
                    return Ok(Receipt {
                        run_id,
                        duplicate: true,
                    });
                }
            }
            let info = self.store.info(id).map_err(database_error)?;
            if info.parent_conversation_id.is_some() {
                return Err(api_error(StatusCode::CONFLICT, "子任务会话仅供查看"));
            }
            let agent_id = match input.agent_id {
                Some(id) => self.store.agent(id).map_err(agents::store_error)?.id,
                None => info.default_agent_id,
            };
            if let Some(inference) = &input.inference {
                let (models, _) = self.model.choices();
                if !models.iter().any(|m| m.id == inference.model)
                    || (!inference.effort.is_empty()
                        && !crate::agent::efforts(&inference.model)
                            .contains(&inference.effort.as_str()))
                {
                    return Err(api_error(
                        StatusCode::BAD_REQUEST,
                        "本轮模型或思考档位不可用，请重新选择",
                    ));
                }
            }
            let workflow = if input.workflow {
                let agent = self.store.agent(agent_id).map_err(agents::store_error)?;
                let plan = agent.settings.preferences.plan();
                if plan.is_none()
                    || !self
                        .store
                        .effective_tools(agent_id, info.project_id)
                        .map_err(database_error)?
                        .delegate_task
                {
                    return Err(api_error(
                        StatusCode::BAD_REQUEST,
                        "请为接收助手配置协作流程并开启委派权限",
                    ));
                }
                plan
            } else {
                None
            };
            let commands = (self.desktop && reply.is_none()).then(Default::default);
            let spaces = match info.project_id {
                Some(project) => self
                    .store
                    .project_workspaces(project)
                    .map_err(database_error)?,
                None => Vec::new(),
            };
            let workspace_id = match input.workspace_id {
                Some(id) if spaces.iter().any(|space| space.id == id) => Some(id),
                Some(_) => {
                    return Err(api_error(StatusCode::BAD_REQUEST, "工作空间不属于当前项目"));
                }
                None if spaces.len() == 1 => Some(spaces[0].id),
                None => None,
            };
            let run_id = queues.enqueue(
                resume,
                id,
                agent_id,
                message.into(),
                reply,
                commands,
                workspace_id,
                workflow,
                input.inference,
                &self.store,
                &request,
            )?;
            Ok(Receipt {
                run_id,
                duplicate: false,
            })
        })?;
        self.dispatch();
        Ok(receipt)
    }
}

// ******************************** 本地服务与路由 ********************************

/// 桌面管道和独立 HTTP 服务共用路由，桌面模式不监听端口。
pub(crate) async fn serve(
    model: ModelClient,
    store: SqliteStore,
    max_turns: usize,
    default_agent_id: i64,
    max_run_steps: usize,
    run_timeout: std::time::Duration,
) -> Result<(), Box<dyn Error>> {
    let stdio = env::args().nth(1).as_deref() == Some("--stdio");
    let secret = if stdio {
        None
    } else {
        env::var("DOGO_WEB_ADMIN_TOKEN").ok()
    };
    if secret
        .as_ref()
        .is_some_and(|s| s.len() < 32 || !s.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err("Web 管理令牌至少 32 位，不可包含空白".into());
    }
    let slots = env::var("DOGO_RUN_SLOTS")
        .unwrap_or_else(|_| "4".into())
        .parse::<usize>()?;
    if slots == 0 || slots > 256 {
        return Err("DOGO_RUN_SLOTS 需要介于 1 和 256".into());
    }
    let rules = store.allocations()?;
    let state = Arc::new(AppState {
        shutdown: Default::default(),
        job_lock: Mutex::new(()),
        max_run_steps,
        run_timeout,
        desktop: stdio || secret.is_some(),
        pipe_events: stdio && env::var("DOGO_PIPE_EVENTS").as_deref() == Ok("1"),
        default_agent_id,
        model,
        tools: tools::AgentToolRegistry::new(store.clone()),
        store,
        queues: Mutex::new(TurnQueues::new(max_turns, slots.min(max_turns), rules)),
        workers: TaskTracker::new(),
    });
    let app = Router::new()
        .route(
            "/api/projects/{id}/workspaces",
            get(projects::workspaces).post(projects::attach),
        )
        .route(
            "/api/projects/{id}/workspaces/{workspace}",
            axum::routing::delete(projects::detach),
        )
        .route("/api/conversations/{id}/runs", get(run_history))
        .route("/api/projects", get(projects::list).post(projects::create))
        .route("/api/models", get(agents::models))
        .route(
            "/api/capabilities",
            get(|State(state): State<Arc<AppState>>| async move {
                Json(json!({"management":state.desktop}))
            }),
        )
        .route("/api/agents", get(agents::list).post(agents::create))
        .route("/api/agents/{id}", get(agents::get).put(agents::update))
        .route(
            "/api/conversations",
            get(conversations).post(create_conversation),
        )
        .route(
            "/api/conversations/{id}/messages",
            get(history::get).post(chat),
        )
        .route(
            "/api/conversations/{id}",
            axum::routing::patch(update_conversation).delete(delete_conversation),
        )
        .route(
            "/api/conversations/{id}/turns",
            axum::routing::post(enqueue),
        )
        .route(
            "/api/conversations/{id}/turns/{turn}",
            axum::routing::delete(stop_turn),
        )
        .route("/api/conversations/{id}/progress", get(progress))
        .nest("/api/agents/{id}", tool_routes::routes())
        .layer(DefaultBodyLimit::max(64 * 1024));
    let app = if state.desktop {
        app.route("/api/activity", get(activity))
            .route("/api/monitor", get(jobs::monitor))
            .route(
                "/api/tasks",
                get(jobs::list).post(jobs::add).put(jobs::allocate),
            )
            .route("/api/tasks/{job}", axum::routing::delete(jobs::remove))
            .route(
                "/api/skills",
                get(projects::global_skills).post(projects::change_global_skill),
            )
            .route("/api/grok", axum::routing::post(grok))
            .route("/api/usage", get(usage))
            .route(
                "/api/providers",
                get(providers).put(update_provider).delete(remove_provider),
            )
            .route(
                "/api/projects/{pid}/notes",
                get(projects::notes).put(projects::save_notes),
            )
            .route(
                "/api/projects/{pid}/terminals",
                get(projects::terminals).post(projects::launch),
            )
            .route(
                "/api/projects/{pid}/terminals/{tid}",
                axum::routing::post(projects::terminal_action),
            )
            .route(
                "/api/projects/{project}/agents/{agent}/permissions",
                get(projects::permissions).put(projects::permissions_update),
            )
            .route(
                "/api/projects/{project}/agents/{agent}/permissions/{grant}",
                axum::routing::delete(projects::revoke),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/skill",
                get(projects::extract_skill),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/graph",
                get(graph_view).post(graph_action),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/graph/{node}/promote",
                axum::routing::post(agents::promote),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/resume",
                axum::routing::post(resume),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/pause",
                axum::routing::post(pause),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/changes",
                get(changes).post(select_changes),
            )
            .route(
                "/api/conversations/{id}/runs/{run}/proposals",
                get(proposals),
            )
            .route(
                "/api/projects/{id}/workspaces/{workspace}/skills",
                get(projects::skills).post(projects::change_skill),
            )
            .route(
                "/api/conversations/{id}/turns/{turn}/commands/{command}",
                axum::routing::post(decide_command),
            )
            .layer(DefaultBodyLimit::max(128 * 1024))
    } else {
        app
    };
    let scheduler = state
        .desktop
        .then(|| tokio::spawn(jobs::scheduler(state.clone())));
    if stdio {
        let notifier = state
            .pipe_events
            .then(|| tokio::spawn(events::notify(state.clone())));
        let result = pipe::serve(app.with_state(state.clone())).await;
        state.shutdown.cancel();
        if let Some(worker) = scheduler {
            worker.await?
        }
        if let Some(worker) = notifier {
            worker.await?
        }
        state.with_queues(|queues| queues.stop_all());
        state.workers.close();
        state.workers.wait().await;
        state.tools.shutdown().await;
        return result;
    }
    let app = app
        .route("/api/conversations/{id}/events", get(events::stream_chat))
        .with_state(Arc::clone(&state));
    let port: u16 = env::var("DOGO_API_PORT")
        .unwrap_or_else(|_| "8787".into())
        .parse()?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let access = Arc::new(access::LocalAccess::new(port, secret)?);
    let app = app
        .layer(access.cors())
        .layer(middleware::from_fn_with_state(access, access::check));
    println!("DogOHarness HTTP API  http://127.0.0.1:{port}");
    let shutdown = state.shutdown.clone();
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown.cancel();
        })
        .await;
    state.shutdown.cancel();
    if let Some(worker) = scheduler {
        worker.await?
    }
    state.with_queues(|queues| queues.stop_all());
    state.workers.close();
    state.workers.wait().await;
    state.tools.shutdown().await;
    result?;
    Ok(())
}

// ******************************** 请求校验与错误响应 ********************************

/// 将错误说明包装成前端统一读取的 `error` 字段。
fn api_error(status: StatusCode, error: impl ToString) -> ApiError {
    (status, Json(json!({ "error": error.to_string() })))
}

/// 把会话不存在、消息位置冲突等数据库错误映射到相应的 HTTP 状态码。
fn database_error(error: rusqlite::Error) -> ApiError {
    match error {
        rusqlite::Error::QueryReturnedNoRows => api_error(StatusCode::NOT_FOUND, "会话不存在"),
        rusqlite::Error::SqliteFailure(code, _)
            if code.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            api_error(StatusCode::CONFLICT, "会话已更新，请重新打开会话")
        }
        _ => api_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

/// 保留上游模型的 429 限流状态，其余回合执行错误返回 502。
fn turn_error(error: Box<dyn Error>) -> ApiError {
    if error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::status)
        == Some(StatusCode::TOO_MANY_REQUESTS)
    {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "模型服务限流，请稍后重试");
    }
    api_error(StatusCode::BAD_GATEWAY, error)
}

// ******************************** 会话与聊天接口 ********************************

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateConversation {
    agent_id: Option<i64>,
    project_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationFilter {
    search: Option<String>,
    agent_id: Option<i64>,
    project_id: Option<i64>,
    participant_agent_id: Option<i64>,
}

fn check_project(store: &SqliteStore, project_id: Option<i64>) -> Result<(), ApiError> {
    if let Some(id) = project_id {
        store.project(id).map_err(projects::store_error)?;
    }
    Ok(())
}

/// 可按默认助手、项目和实际参加过回合的助手筛选。省略所有条件时列出默认助手的会话。
async fn conversations(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ConversationFilter>,
) -> ApiResult {
    let list = state.with_store(|store| {
        check_project(store, filter.project_id)?;
        store
            .list(
                filter.agent_id.or_else(|| {
                    (filter.project_id.is_none() && filter.participant_agent_id.is_none())
                        .then_some(state.default_agent_id)
                }),
                filter.project_id,
                filter.participant_agent_id,
                filter.search.as_deref(),
            )
            .map_err(agents::store_error)
    })?;
    Ok(Json(json!({ "conversations": list })))
}

/// 创建空会话并返回其 ID，供网页随后发送首条消息。
async fn create_conversation(
    State(state): State<Arc<AppState>>,
    input: Option<Json<CreateConversation>>,
) -> ApiResult {
    let selection = input.map(|Json(selection)| selection).unwrap_or_default();
    let info = state.with_store(|store| {
        check_project(store, selection.project_id)?;
        store
            .create(
                selection.agent_id.unwrap_or(state.default_agent_id),
                selection.project_id,
            )
            .map_err(agents::store_error)
    })?;
    Ok(Json(json!(info)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversationEdit {
    title: Option<String>,
    default_agent_id: Option<i64>,
}

/// 修改标题或移交默认助手。与入队共用队列锁，已受理回合继续由原执行助手处理。
async fn update_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<ConversationEdit>,
) -> ApiResult {
    let title = input.title.as_deref().map(str::trim);
    if title == Some("") {
        return Err(api_error(StatusCode::BAD_REQUEST, "会话标题不能为空"));
    }
    if title.is_none() && input.default_agent_id.is_none() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请提供会话标题或默认助手",
        ));
    }
    let info = state.with_queues(|_| {
        if let Some(agent_id) = input.default_agent_id {
            state.store.agent(agent_id).map_err(agents::store_error)?;
        }
        state
            .store
            .update_conversation(id, title, input.default_agent_id)
            .map_err(database_error)
    })?;
    Ok(Json(json!(info)))
}

/// 删除历史后，旧会话地址失效。
async fn delete_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    state.with_queues(|queues| queues.delete_conversation(&state.store, id))?;
    Ok(StatusCode::NO_CONTENT)
}

/// 供页面轮询指定会话的队列和最近失败记录，省去重复读取聊天历史。
async fn progress(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.with_queues(|queues| {
        state.store.info(id).map_err(database_error)?;
        let progress = state
            .store
            .add_progress(id, queues.progress(id), state.desktop)
            .map_err(database_error)?;
        Ok(Json(progress))
    })
}

/// Only affects the receiving assistant for one turn, never its collaborators.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Inference {
    model: String,
    #[serde(default)]
    effort: String,
    #[serde(default)]
    quick: bool,
}

#[derive(serde::Serialize)]
struct Receipt {
    run_id: i64,
    duplicate: bool,
}

/// 网页发送一条用户消息时的 JSON 请求体，会话 ID 来自路由路径。
#[derive(Deserialize, serde::Serialize)]
struct ChatInput {
    request_id: Option<String>,
    inference: Option<Inference>,
    #[serde(default)]
    workflow: bool,
    workspace_id: Option<i64>,
    message: String,
    agent_id: Option<i64>,
}

/// 通过 [`TurnQueues::enqueue`] 受理消息。队列从空变为非空时启动后台任务，
/// 当前 HTTP 请求通过 oneshot 等待本条消息的结果。
async fn chat(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<ChatInput>,
) -> ApiResult {
    let (reply, result) = oneshot::channel();
    let receipt = state.submit(id, input, Some(reply), None)?;
    if receipt.duplicate {
        return Ok(Json(json!(receipt)));
    }
    // HTTP 断开只会丢弃接收端。后台任务负责排完这个会话里已受理的消息。
    result
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "会话任务中断"))?
}

/// 网页只等待入队确认，随后通过历史和进度接口跟踪回合。
async fn enqueue(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<ChatInput>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    let receipt = state.submit(id, input, None, None)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    #[serde(default)]
    extra_steps: usize,
    rework: Option<crate::store::Rework>,
}

async fn resume(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(body): Json<Resume>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    if body.extra_steps > 256 {
        return Err(api_error(StatusCode::BAD_REQUEST, "每次最多追加 256 步"));
    }
    let payload = state
        .with_store(|s| s.resume_payload(chat, run))
        .map_err(database_error)?
        .ok_or_else(|| {
            api_error(
                StatusCode::CONFLICT,
                "任务不可恢复，历史已变化或存在结果未知的操作，请先核对记录",
            )
        })?;
    let input: ChatInput = serde_json::from_value(payload)
        .map_err(|_| api_error(StatusCode::CONFLICT, "缺少可恢复的原始请求"))?;
    let receipt = state.submit(chat, input, None, Some((run, body)))?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

async fn pause(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    if !state
        .with_store(|s| s.pause(chat, run))
        .map_err(database_error)?
    {
        return Err(api_error(StatusCode::CONFLICT, "没有正在执行的任务"));
    }
    Ok(StatusCode::ACCEPTED)
}

/// 停止指定回合，同会话排在后面的消息继续执行。
async fn stop_turn(
    State(state): State<Arc<AppState>>,
    Path((id, turn)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    state.with_queues(|queues| queues.cancel(id, turn, &state.store))?;
    state.dispatch();
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    allow: bool,
    scope: Option<String>,
}

async fn decide_command(
    State(state): State<Arc<AppState>>,
    Path((id, turn, command)): Path<(i64, i64, u64)>,
    Json(decision): Json<Decision>,
) -> Result<StatusCode, ApiError> {
    let scope = decision.scope.as_deref().unwrap_or("once");
    if !matches!(scope, "once" | "task" | "session" | "project") {
        return Err(api_error(StatusCode::BAD_REQUEST, "无效的命令授权范围"));
    }
    if !state.with_queues(|queues| queues.decide(id, turn, command, decision.allow, scope)) {
        return Err(api_error(StatusCode::CONFLICT, "命令已处理或审批已失效"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ProposalRequest {
    id: Option<i64>,
}
async fn changes(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Query(request): Query<ProposalRequest>,
) -> ApiResult {
    state
        .with_store(|s| s.changes(chat, run, request.id))
        .map(Json)
        .map_err(database_error)
}

#[derive(Deserialize)]
struct Selection {
    files: Vec<crate::store::Pick>,
}

async fn select_changes(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(request): Json<Selection>,
) -> ApiResult {
    let count = state
        .with_queues(|_| state.store.select_changes(chat, run, &request.files))
        .map_err(|e| api_error(StatusCode::CONFLICT, e))?;
    Ok(Json(json!({"updated":count})))
}

async fn proposals(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Query(request): Query<ProposalRequest>,
) -> ApiResult {
    let proposals = state
        .with_store(|s| s.proposals(chat, run, request.id))
        .map_err(database_error)?;
    Ok(Json(json!({"proposals":proposals})))
}

async fn activity(State(state): State<Arc<AppState>>) -> ApiResult {
    let tasks = state
        .with_store(|store| store.activity())
        .map_err(database_error)?;
    Ok(Json(json!({"tasks":tasks})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrokInput {
    action: String,
    client_id: Option<String>,
}

async fn grok(State(state): State<Arc<AppState>>, Json(input): Json<GrokInput>) -> ApiResult {
    let auth = &state.model.grok;
    match input.action.as_str() {
        "login" => auth.start(input.client_id.unwrap_or_default()).await,
        "poll" => auth.poll().await,
        "cancel" => auth.disconnect(false).await,
        "logout" => auth.disconnect(true).await,
        _ => Err("未知操作".into()),
    }
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}
async fn usage(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .with_store(|s| s.usage())
        .map(Json)
        .map_err(database_error)
}
async fn providers(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.model.catalog.read().unwrap().view()))
}
fn change_provider(state: &AppState, p: crate::config::Provider, delete: bool) -> ApiResult {
    state.with_queues(|q| {
        if !q.idle() {
            return Err(api_error(
                StatusCode::CONFLICT,
                "请等待当前任务完成后修改模型连接",
            ));
        }
        state
            .model
            .catalog
            .write()
            .unwrap()
            .update(p, delete)
            .map(Json)
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
    })
}
async fn update_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<crate::config::Provider>,
) -> ApiResult {
    change_provider(&state, input, false)
}
async fn remove_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<crate::config::Provider>,
) -> ApiResult {
    change_provider(&state, input, true)
}

async fn graph_view(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
) -> ApiResult {
    state
        .with_store(|s| s.graph_view(chat, run))
        .map(Json)
        .map_err(database_error)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphAction {
    id: usize,
    #[serde(default)]
    revision: i64,
    action: String,
    stage: Option<crate::agent::Stage>,
    #[serde(default)]
    feedback: String,
}
async fn graph_action(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<GraphAction>,
) -> ApiResult {
    state.with_store(|s| {
        if let Some(stage) = &input.stage {
            let history = s.runs(chat, false).map_err(database_error)?;
            let lead = history
                .iter()
                .find(|r| r["id"] == run)
                .and_then(|r| r["agent_id"].as_i64())
                .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "无此任务"))?;
            let agent = s.agent(lead).map_err(database_error)?;
            let prefs = &agent.settings.preferences;
            stage
                .validate(prefs)
                .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
            if stage.agent_id.is_some_and(|id| {
                id == lead
                    || !s
                        .agent(id)
                        .is_ok_and(|a| prefs.permits_target(id, &a.settings.model))
            }) {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "助手未授权或任务内容不合法",
                ));
            }
        }
        if !s
            .graph_action(
                chat,
                run,
                input.id,
                input.revision,
                &input.action,
                input.stage,
                input.feedback.trim(),
            )
            .map_err(database_error)?
        {
            return Err(api_error(
                StatusCode::CONFLICT,
                "任务状态已变化或依赖无效，请刷新后核对",
            ));
        }
        s.graph_view(chat, run).map(Json).map_err(database_error)
    })
}

async fn run_history(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    let runs = state
        .with_store(|store| {
            store.info(id)?;
            store.runs(id, state.desktop)
        })
        .map_err(database_error)?;
    Ok(Json(json!({"runs":runs})))
}
