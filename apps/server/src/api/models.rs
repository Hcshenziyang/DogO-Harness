//! 供应商与用量接口。修改连接必须与新回合入队互斥。
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GrokInput {
    action: String,
    client_id: Option<String>,
}

pub(super) async fn grok(
    State(state): State<Arc<AppState>>,
    Json(input): Json<GrokInput>,
) -> ApiResult {
    let auth = &state.runs.model.grok;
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
pub(super) async fn capability_config(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.runs.model.capability_config()))
}

pub(super) async fn capability_config_editor(State(state): State<Arc<AppState>>) -> ApiResult {
    tokio::task::block_in_place(|| state.runs.model.capability_config_editor())
        .map(Json)
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, error))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CapabilityConfigInput {
    content: String,
    original: String,
    exists: bool,
}

pub(super) async fn save_capability_config(
    State(state): State<Arc<AppState>>,
    Json(input): Json<CapabilityConfigInput>,
) -> ApiResult {
    state
        .runs
        .save_capability_config(
            &input.content,
            input.exists.then_some(input.original.as_str()),
        )
        .map(Json)
        .map_err(run_error)
}

pub(super) async fn reload_capability_config(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .runs
        .reload_capability_config()
        .map(Json)
        .map_err(run_error)
}

pub(super) async fn concurrency(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(tokio::task::block_in_place(|| {
        state.runs.model.concurrency()
    })))
}

pub(super) async fn update_concurrency(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::llm::ConcurrencySettings>,
) -> ApiResult {
    state
        .runs
        .update_model_concurrency(input)
        .map(Json)
        .map_err(run_error)
}

pub(super) async fn providers(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(state.runs.model.providers()))
}
pub(super) async fn update_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::config::Provider>,
) -> ApiResult {
    state
        .runs
        .change_provider(input, false)
        .map(Json)
        .map_err(run_error)
}
pub(super) async fn remove_provider(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::config::Provider>,
) -> ApiResult {
    state
        .runs
        .change_provider(input, true)
        .map(Json)
        .map_err(run_error)
}

pub(super) async fn discover(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::config::Provider>,
) -> ApiResult {
    let (models, capabilities) = state
        .runs
        .model
        .discover_models(input.clone())
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    // 目录声明的能力按连接记录，换新服务或新订阅不再需要改代码。
    state
        .runs
        .save_discovered(&input.name.to_ascii_lowercase(), capabilities)
        .map_err(run_error)?;
    Ok(Json(json!({"models":models})))
}

/// 设置面板的订阅与来源列表。隐藏模型不影响已保存助手的推理。
fn source_list(state: &Arc<AppState>) -> ApiResult {
    let (sources, warning) = state.runs.model.sources();
    Ok(Json(
        json!({"sources":sources,"warning":warning,"cli":state.runs.model.cli_sources()}),
    ))
}

pub(super) async fn sources(State(state): State<Arc<AppState>>) -> ApiResult {
    source_list(&state)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExposureInput {
    id: String,
    exposed: Vec<String>,
}

pub(super) async fn update_source(
    State(state): State<Arc<AppState>>,
    Json(input): Json<ExposureInput>,
) -> ApiResult {
    state
        .runs
        .model
        .expose(&input.id, &input.exposed)
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    source_list(&state)
}

/// 只扫描本机 oMLX 的模型目录，不写入配置。
pub(super) async fn scan_local(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .runs
        .model
        .scan_local()
        .await
        .map(|models| Json(json!({"models":models})))
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

/// 重新发现本机命令行助手的路径与模型列表。启动子进程读取 --help，可能需要数秒。
pub(super) async fn rescan_cli(State(state): State<Arc<AppState>>) -> ApiResult {
    state
        .runs
        .model
        .rescan_cli()
        .await
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    source_list(&state)
}
