//! 会话元信息与历史分页。涉及运行状态的读取或修改交给运行服务。
use super::*;
use dogo_harness::runs::Page;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateConversation {
    agent_id: Option<i64>,
    project_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConversationFilter {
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
pub(super) async fn list(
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
pub(super) async fn create_conversation(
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
pub(super) struct ConversationEdit {
    title: Option<String>,
    default_agent_id: Option<i64>,
}

/// 修改标题或移交默认助手。与入队共用队列锁，已受理回合继续由原执行助手处理。
pub(super) async fn update_conversation(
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

    let info = state
        .runs
        .update_conversation(id, title, input.default_agent_id)
        .map_err(run_error)?;
    Ok(Json(json!(info)))
}

/// 删除历史后，旧会话地址失效。
pub(super) async fn delete_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    state.runs.delete_conversation(id).map_err(run_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn history(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(page): Query<Page>,
) -> ApiResult {
    state.runs.history(id, page).map(Json).map_err(run_error)
}

/// 供页面轮询指定会话的队列和最近失败记录，省去重复读取聊天历史。
pub(super) async fn progress(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.runs.progress(id).map(Json).map_err(run_error)
}
