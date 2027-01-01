//! 经验的人工查看与纠正只开放给本机管理端。客户端不能指定身份、写入范围或共享目的地。
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Filter {
    project: Option<String>,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    q: String,
    order: Option<String>,
    #[serde(default)]
    offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Correction {
    source_run: i64,
    version: i64,
    topic: String,
    content: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Removal {
    source_run: i64,
    version: i64,
}

fn require_management(managed: bool) -> Result<(), ApiError> {
    if !managed {
        return Err(api_error(StatusCode::FORBIDDEN, "经验库仅开放给本机管理端"));
    }
    Ok(())
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<Filter>,
) -> ApiResult {
    require_management(state.runs.managed())?;
    state
        .with_store(|store| {
            store.experience_library(
                state.startup_agent_id,
                filter.project.as_deref().unwrap_or("all"),
                &filter.origin,
                &filter.q,
                filter.order.as_deref().unwrap_or("recent"),
                filter.offset,
            )
        })
        .map(Json)
        .map_err(|err| match err {
            rusqlite::Error::InvalidQuery => api_error(
                StatusCode::BAD_REQUEST,
                "请检查筛选条件，搜索词最多 128 字。",
            ),
            other => database_error(other),
        })
}

fn change(
    state: &AppState,
    id: i64,
    source: i64,
    version: i64,
    edit: Option<(&str, &str)>,
) -> ApiResult {
    require_management(state.runs.managed())?;
    let changed = state
        .with_store(|store| {
            store.manage_experience(state.startup_agent_id, id, source, version, edit)
        })
        .map_err(|err| match err {
            rusqlite::Error::InvalidQuery => api_error(
                StatusCode::BAD_REQUEST,
                "请检查主题和正文长度，并移除敏感信息、链接或命令。",
            ),
            other => database_error(other),
        })?;
    if !changed {
        return Err(api_error(
            StatusCode::CONFLICT,
            "这条经验已更新或不可用，请刷新后重试。",
        ));
    }
    Ok(Json(json!({"ok":true})))
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(edit): Json<Correction>,
) -> ApiResult {
    change(
        &state,
        id,
        edit.source_run,
        edit.version,
        Some((&edit.topic, &edit.content)),
    )
}

pub(super) async fn delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(item): Json<Removal>,
) -> ApiResult {
    change(&state, id, item.source_run, item.version, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_harness::config::HostAccess;

    #[test]
    fn only_local_management_can_access_and_the_client_cannot_widen_a_scope() {
        let error = require_management(HostAccess::Standard.managed()).unwrap_err();
        assert_eq!(error.0, StatusCode::FORBIDDEN);
        assert!(
            serde_json::from_value::<Correction>(json!({"source_run":1,"version":2,
            "topic":"t","content":"x","share":"global"}))
            .is_err()
        );
        assert!(serde_json::from_value::<Removal>(json!({"source_run":1})).is_err());
    }
}
