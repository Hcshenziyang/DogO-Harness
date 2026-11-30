//! 网页通过 [`enqueue`] 提交消息，由 [`AppState::run_queue`] 调用 [`agent_loop::run_turn`]。
//! 回合结束后，[`TurnQueues::finish`] 处理结果并取下一条消息。

mod access;
mod agents;
mod history;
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
        loop {
            let result = match self.with_store(|store| store.load(id)) {
                Ok((conversation, checkpoint)) => tokio::select! {
                    biased;
                    _ = work.cancel.cancelled() => Err(turns::cancelled()),
                    result = agent_loop::run_turn(&self.model, conversation, &work.message, &self.tools) =>
                        result.map(|completed| (completed, checkpoint)).map_err(turn_error),
                },
                Err(error) => Err(database_error(error)),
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
            self.store.info(id).map_err(database_error)?;
            queues.enqueue(id, message.into(), reply)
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
            axum::routing::patch(rename_conversation).delete(delete_conversation),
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
struct AgentSelection {
    agent_id: Option<i64>,
}

/// 只列出指定助手的会话。未带筛选条件的旧客户端使用默认助手。
async fn conversations(
    State(state): State<Arc<AppState>>,
    Query(selection): Query<AgentSelection>,
) -> ApiResult {
    let list = state
        .with_store(|store| store.list(selection.agent_id.unwrap_or(DEFAULT_AGENT_ID)))
        .map_err(agents::store_error)?;
    Ok(Json(json!({ "conversations": list })))
}

/// 创建空会话并返回其 ID，供网页随后发送首条消息。
async fn create_conversation(
    State(state): State<Arc<AppState>>,
    input: Option<Json<AgentSelection>>,
) -> ApiResult {
    let agent_id = input
        .and_then(|Json(selection)| selection.agent_id)
        .unwrap_or(DEFAULT_AGENT_ID);
    let info = state
        .with_store(|store| store.create(agent_id))
        .map_err(agents::store_error)?;
    Ok(Json(json!(info)))
}

#[derive(Deserialize)]
struct RenameInput {
    title: String,
}

/// 修改侧栏标题，保留原有消息。
async fn rename_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<RenameInput>,
) -> ApiResult {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "会话标题不能为空"));
    }
    let info = state
        .with_store(|store| store.rename(id, title))
        .map_err(database_error)?;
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
