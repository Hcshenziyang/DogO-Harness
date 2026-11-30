//! 网页通过 [`enqueue`] 提交消息，由 [`AppState::run_queue`] 调用 [`agent_loop::TurnRunner::run_conversation`]。
//! 回合结束后，[`TurnQueues::finish`] 处理结果并取下一条消息。

mod access;
mod agents;
mod history;
mod projects;
mod tool_routes;
mod turns;

use crate::{agent::DEFAULT_AGENT_ID, agent_loop, llm::ModelClient, store::SqliteStore, tools};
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
    async fn run_queue(self: Arc<Self>, id: i64, mut work: turns::TurnWork) {
        let runner = agent_loop::TurnRunner {
            client: &self.model,
            registry: &self.tools,
            store: &self.store,
        };
        loop {
            let context = self.with_store(|store| {
                let (conversation, checkpoint) =
                    store.load(id, work.agent_id).map_err(database_error)?;
                let agent = store.agent(work.agent_id).map_err(agents::store_error)?;
                Ok((agent, conversation, checkpoint))
            });
            let result = match context {
                Ok((agent, conversation, checkpoint)) => tokio::select! {
                    biased;
                    _ = work.cancel.cancelled() => Err(turns::cancelled()),
                    result = runner.run_conversation(&agent, conversation, &work.message) =>
                        result.map(|completed| (completed, checkpoint)).map_err(turn_error),
                },
                Err(error) => Err(error),
            };
            match self.with_queues(|queues| queues.finish(&self.store, id, result)) {
                Some(next) => work = next,
                None => return,
            }
        }
    }

    /// 两种提交入口共用同一条 FIFO。只有原本为空的队列需要启动后台任务。
    fn submit(
        self: &Arc<Self>,
        id: i64,
        input: ChatInput,
        reply: Option<oneshot::Sender<ApiResult>>,
    ) -> Result<(), ApiError> {
        let message = input.message.trim();
        if message.is_empty() {
            return Err(api_error(StatusCode::BAD_REQUEST, "请输入消息"));
        }
        if let Some(first) = self.with_queues(|queues| {
            let info = self.store.info(id).map_err(database_error)?;
            if info.parent_conversation_id.is_some() {
                return Err(api_error(StatusCode::CONFLICT, "子任务会话仅供查看"));
            }
            let agent_id = match input.agent_id {
                Some(id) => self.store.agent(id).map_err(agents::store_error)?.id,
                None => info.default_agent_id,
            };
            queues.enqueue(id, agent_id, message.into(), reply)
        })? {
            self.workers.spawn(Arc::clone(self).run_queue(id, first));
        }
        Ok(())
    }
}

// ******************************** 本地服务与路由 ********************************

/// 监听本机 HTTP API。收到退出信号后等已受理的回合结束，再关闭 MCP。
pub(crate) async fn serve(
    model: ModelClient,
    store: SqliteStore,
    max_turns: usize,
) -> Result<(), Box<dyn Error>> {
    let port: u16 = env::var("DOGO_API_PORT")
        .unwrap_or_else(|_| "8787".into())
        .parse()?;
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let access = Arc::new(access::LocalAccess::new(port)?);
    let state = Arc::new(AppState {
        model,
        tools: tools::AgentToolRegistry::new(store.clone()),
        store,
        queues: Mutex::new(TurnQueues::new(max_turns)),
        workers: TaskTracker::new(),
    });
    let app = Router::new()
        .route("/api/projects", get(projects::list).post(projects::create))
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
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(access.cors())
        .layer(middleware::from_fn_with_state(access, access::check))
        .with_state(Arc::clone(&state));
    println!("DogOHarness HTTP API  http://127.0.0.1:{port}");
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await;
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
                filter.agent_id,
                filter.project_id,
                filter.participant_agent_id,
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
                selection.agent_id.unwrap_or(DEFAULT_AGENT_ID),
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
        Ok(Json(queues.progress(id)))
    })
}

/// 网页发送一条用户消息时的 JSON 请求体，会话 ID 来自路由路径。
#[derive(Deserialize)]
struct ChatInput {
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
    state.submit(id, input, Some(reply))?;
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
) -> Result<StatusCode, ApiError> {
    state.submit(id, input, None)?;
    Ok(StatusCode::ACCEPTED)
}

/// 停止指定回合，同会话排在后面的消息继续执行。
async fn stop_turn(
    State(state): State<Arc<AppState>>,
    Path((id, turn)): Path<(i64, u64)>,
) -> Result<StatusCode, ApiError> {
    state.with_queues(|queues| queues.cancel(id, turn))?;
    Ok(StatusCode::NO_CONTENT)
}
