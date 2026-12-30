//! 设置中的人工提议收件箱。评估结果只更新本地标记，不向执行器发送任何操作。
use super::*;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Filter {
    status: String,
    kind: String,
    q: String,
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    source_run: i64,
    status: String,
}

fn require_management(managed: bool) -> Result<(), ApiError> {
    if !managed {
        return Err(api_error(StatusCode::FORBIDDEN, "改进建议仅开放给管理端"));
    }
    Ok(())
}

fn valid_status(status: &str) -> bool {
    matches!(status, "pending" | "accepted" | "declined")
}

pub(super) async fn list(
    State(state): State<Arc<AppState>>,
    Query(filter): Query<Filter>,
) -> ApiResult {
    require_management(state.runs.managed())?;
    if !filter.status.is_empty() && !valid_status(&filter.status) {
        return Err(api_error(StatusCode::BAD_REQUEST, "建议状态无效"));
    }
    if !matches!(
        filter.kind.as_str(),
        "" | "new_tool" | "builtin_tool" | "harness_core"
    ) {
        return Err(api_error(StatusCode::BAD_REQUEST, "建议类型无效"));
    }
    let query = filter.q.trim();
    if query.chars().count() > 128 || query.contains('\0') {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "搜索内容应在 128 个字符以内且不能含空字符",
        ));
    }
    let limit = filter.limit.unwrap_or(30);
    if !(1..=100).contains(&limit) || i64::try_from(filter.offset).is_err() {
        return Err(api_error(StatusCode::BAD_REQUEST, "分页范围无效"));
    }
    state
        .with_store(|store| {
            store.proposal_inbox(&filter.status, &filter.kind, query, filter.offset, limit)
        })
        .map(Json)
        .map_err(database_error)
}

pub(super) async fn update(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(review): Json<Review>,
) -> ApiResult {
    require_management(state.runs.managed())?;
    if id <= 0 || review.source_run <= 0 || !valid_status(&review.status) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "建议编号、来源或状态无效",
        ));
    }
    let saved = state
        .with_store(|store| store.set_proposal_status(id, review.source_run, &review.status))
        .map_err(database_error)?;
    if !saved {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "改进建议已不可用，请刷新列表",
        ));
    }
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_harness::config::HostAccess;

    #[test]
    fn standard_host_cannot_manage_proposals() {
        let error = require_management(HostAccess::Standard.managed()).unwrap_err();
        assert_eq!(error.0, StatusCode::FORBIDDEN);
    }
}
