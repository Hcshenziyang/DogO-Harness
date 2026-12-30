//! 会话元信息与历史分页。涉及运行状态的读取或修改交给运行服务。
use super::*;
use dogo_harness::runs::Page;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateConversation {
    project_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConversationFilter {
    search: Option<String>,
    limit: Option<u32>,
    after: Option<String>,
    chat_id: Option<i64>,
    branch_group: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    ordinary: bool,
    #[serde(default)]
    all_scopes: bool,
    project_id: Option<i64>,
}

fn check_project(store: &SqliteStore, project_id: Option<i64>) -> Result<(), ApiError> {
    if let Some(id) = project_id {
        store.project(id).map_err(projects::store_error)?;
    }
    Ok(())
}

/// 会话按项目、归档状态和分支筛选。
pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<ConversationFilter>,
) -> encoding::Result {
    if filter.all_scopes && (filter.ordinary || filter.project_id.is_some()) {
        return Err(api_error(StatusCode::BAD_REQUEST, "会话筛选范围冲突"));
    }
    let after = filter
        .after
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| api_error(StatusCode::BAD_REQUEST, "会话分页游标无效"))?;
    let list = state.with_store(|store| {
        check_project(store, filter.project_id)?;
        store
            .list_page(dogo_storage::ConversationQuery {
                project_id: filter.project_id,
                search: filter.search.as_deref(),
                archived: filter.archived,
                ordinary: filter.ordinary,
                limit: Some(filter.limit.unwrap_or(80)),
                after,
                chat_id: filter.chat_id,
                branch_group: filter.branch_group.as_deref(),
            })
            .map_err(agents::store_error)
    })?;
    encoding::json(&list, encoding::DEFAULT)
}

/// 创建空会话并返回其 ID，供客户端随后发送首条消息。
pub(super) async fn create_conversation(
    State(state): State<Arc<AppState>>,
    input: Option<Json<CreateConversation>>,
) -> ApiResult {
    let selection = input.map(|Json(selection)| selection).unwrap_or_default();
    let info = state.with_store(|store| {
        check_project(store, selection.project_id)?;
        store
            .create(state.startup_agent_id, selection.project_id)
            .map_err(agents::store_error)
    })?;
    Ok(Json(json!(info)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ConversationEdit {
    title: Option<String>,
    pinned: Option<bool>,
    archived: Option<bool>,
    #[serde(default, deserialize_with = "project_change")]
    project_id: Option<Option<i64>>,
}

// 缺省表示不移动，显式 null 表示移出项目。
fn project_change<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<i64>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

pub(super) async fn markdown(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> encoding::Result {
    #[derive(serde::Serialize)]
    struct Export {
        markdown: String,
    }
    let markdown = state.runs.export_markdown(id).map_err(run_error)?;
    encoding::json(&Export { markdown }, encoding::DOCUMENT)
}

/// 修改标题或整理会话。
pub(super) async fn update_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<ConversationEdit>,
) -> ApiResult {
    let title = input.title.as_deref().map(str::trim);
    if title == Some("") {
        return Err(api_error(StatusCode::BAD_REQUEST, "会话标题不能为空"));
    }
    if input.project_id.is_some() || input.pinned.is_some() || input.archived.is_some() {
        if title.is_some() {
            return Err(api_error(StatusCode::BAD_REQUEST, "请单独修改会话标题"));
        }
        let info = state
            .runs
            .organize_chat(id, input.project_id, input.pinned, input.archived)
            .map_err(run_error)?;
        return Ok(Json(json!(info)));
    }
    if title.is_none() {
        return Err(api_error(StatusCode::BAD_REQUEST, "请提供会话标题"));
    }

    let info = state
        .runs
        .update_conversation(id, title)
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
) -> encoding::Result {
    let history = state.runs.history(id, page).map_err(run_error)?;
    encoding::json(&history, encoding::HISTORY)
}

/// 供页面轮询指定会话的队列和最近失败记录，省去重复读取聊天历史。
pub(super) async fn progress(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> ApiResult {
    state.runs.progress(id).map(Json).map_err(run_error)
}
