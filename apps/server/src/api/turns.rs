//! 同步聊天等待本轮结果。异步提交与恢复只返回受理回执。
use super::*;
use dogo_harness::runs::{Receipt, Resume, RunRequest, SteerInput};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ImageQuery {
    offset: usize,
    preview: bool,
}

pub(super) async fn image(
    State(state): State<Arc<AppState>>,
    Path((chat, digest)): Path<(i64, String)>,
    Query(query): Query<ImageQuery>,
) -> encoding::Result {
    #[derive(serde::Serialize)]
    struct Image {
        data: String,
        total: usize,
    }
    let (data, total) = tokio::task::block_in_place(|| {
        state
            .runs
            .image_chunk(chat, &digest, query.preview, query.offset)
    })
    .map_err(run_error)?;
    encoding::json(&Image { data, total }, encoding::IMAGE)
}

pub(super) async fn chat(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<RunRequest>,
) -> encoding::Result {
    state.ensure_chat_identity(id).map_err(run_error)?;
    let reply = state.runs.chat(id, input).await.map_err(run_error)?;
    encoding::json(&reply, encoding::HISTORY)
}

/// 客户端只等待入队确认，随后通过历史和进度接口跟踪回合。
pub(super) async fn enqueue(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<RunRequest>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    state.ensure_chat_identity(id).map_err(run_error)?;
    let receipt = state
        .runs
        .run(id, input)
        .map(|run| run.receipt())
        .map_err(run_error)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WindowReply {
    step: i64,
    action: String,
    #[serde(default)]
    text: String,
    frame: Option<String>,
}

pub(super) async fn window(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<WindowReply>,
) -> ApiResult {
    state
        .runs
        .window_reply(
            chat,
            run,
            input.step,
            &input.action,
            &input.text,
            input.frame.filter(|url| {
                url.len() <= 8 * 1024 * 1024
                    && (url.starts_with("data:image/jpeg;base64,")
                        || url.starts_with("data:image/png;base64,"))
            }),
        )
        .map(Json)
        .map_err(run_error)
}

/// 执行中切换本轮权限模式。下一步立刻生效，已受理的操作不追溯。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PermissionRequest {
    mode: dogo_harness::tools::PermissionMode,
}

pub(super) async fn permission(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<PermissionRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .runs
        .set_permission_mode(chat, run, input.mode)
        .map_err(run_error)?;
    Ok(StatusCode::ACCEPTED)
}

/// 只确认讨论已受理。答复和是否介入随原运行进度推送。
pub(super) async fn discuss(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<SteerInput>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    state.ensure_chat_identity(chat).map_err(run_error)?;
    let receipt = state.runs.discuss(chat, run, input).map_err(run_error)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

/// 给正在执行的指定回合补充要求。不会创建新任务或改变后续队列。
pub(super) async fn steer(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<SteerInput>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    state.ensure_chat_identity(chat).map_err(run_error)?;
    let receipt = state.runs.steer(chat, run, input).map_err(run_error)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) async fn resume(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(body): Json<Resume>,
) -> Result<(StatusCode, Json<Receipt>), ApiError> {
    state.ensure_chat_identity(chat).map_err(run_error)?;
    let receipt = state.runs.resume(chat, run, body).map_err(run_error)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

pub(super) async fn pause(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    state.runs.pause(chat, run).map_err(run_error)?;
    Ok(StatusCode::ACCEPTED)
}

/// 停止指定回合，同会话排在后面的消息继续执行。
pub(super) async fn stop_turn(
    State(state): State<Arc<AppState>>,
    Path((id, turn)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    state.runs.cancel(id, turn).map_err(run_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Decision {
    allow: bool,
    scope: Option<String>,
}

pub(super) async fn decide_command(
    State(state): State<Arc<AppState>>,
    Path((id, turn, command)): Path<(i64, i64, u64)>,
    Json(decision): Json<Decision>,
) -> Result<StatusCode, ApiError> {
    let scope = decision.scope.as_deref().unwrap_or("once");

    state
        .runs
        .decide(id, turn, command, decision.allow, scope)
        .map_err(run_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct ChangeRequest {
    id: Option<i64>,
}
pub(super) async fn changes(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Query(request): Query<ChangeRequest>,
) -> encoding::Result {
    let changes = state
        .with_store(|s| s.changes(chat, run, request.id))
        .map_err(database_error)?;
    encoding::json(&changes, encoding::HISTORY)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Checkpoint {
    confirm: bool,
    picks: Vec<dogo_storage::Pick>,
}

pub(super) async fn restore_checkpoint(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
    Json(input): Json<Checkpoint>,
) -> ApiResult {
    state.ensure_chat_identity(chat).map_err(run_error)?;
    if !state.runs.managed() || !input.confirm {
        return Err(api_error(StatusCode::FORBIDDEN, "请在桌面端确认文件变更"));
    }
    let count = state
        .runs
        .select_changes(chat, run, &input.picks)
        .map_err(run_error)?;
    Ok(Json(json!({"updated":count})))
}

pub(super) async fn activity(State(state): State<Arc<AppState>>) -> ApiResult {
    let tasks = state
        .with_store(|store| store.activity())
        .map_err(database_error)?;
    Ok(Json(json!({"tasks":tasks})))
}

/// 复盘提议仅供管理端人工阅读，此处没有发布、分派或测试入口。
pub(super) async fn learning(
    State(state): State<Arc<AppState>>,
    Path((chat, run)): Path<(i64, i64)>,
) -> ApiResult {
    if !state.runs.managed() {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "调度学习记录仅开放给管理端",
        ));
    }
    state
        .with_store(|store| store.supervisor_learning_detail(chat, run))
        .map(Json)
        .map_err(database_error)
}

pub(super) async fn run_history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(mut filter): Query<dogo_storage::RunQuery>,
) -> encoding::Result {
    filter.limit.get_or_insert(40);
    filter.run_limit.get_or_insert(20);
    let page = state
        .with_store(|store| {
            store.info(id)?;
            store.run_page(id, state.runs.managed(), filter)
        })
        .map_err(database_error)?;
    encoding::json(&page, encoding::HISTORY)
}

#[derive(Deserialize)]
pub(super) struct ResultQuery {
    #[serde(default)]
    offset: usize,
}

pub(super) async fn step_result(
    State(state): State<Arc<AppState>>,
    Path((chat, run, step)): Path<(i64, i64, i64)>,
    Query(query): Query<ResultQuery>,
) -> ApiResult {
    if !state.runs.managed() {
        return Err(api_error(StatusCode::FORBIDDEN, "执行详情仅开放给管理端"));
    }
    state
        .with_store(|store| store.step_result(chat, run, step, query.offset))
        .map(Json)
        .map_err(database_error)
}
