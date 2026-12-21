//! 分支由服务按已保存的提问定位，客户端无法注入历史消息。
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Question {
    position: i64,
    #[serde(default)]
    branch: bool,
    original: String,
    project_id: Option<i64>,
    agent_id: i64,
}

pub(super) async fn fork(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(input): Json<Question>,
) -> ApiResult {
    let info = state
        .runs
        .fork_question(
            id,
            input.position,
            &input.original,
            input.project_id,
            input.agent_id,
            input.branch,
        )
        .map_err(run_error)?;
    Ok(Json(json!(info)))
}
