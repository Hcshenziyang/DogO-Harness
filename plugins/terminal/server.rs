//! 用户手动启动与输入只在管理端挂载。进程归属、停止和回收由宿主管理。
use crate::api::{
    ApiResult, AppState, agent_error, api_error,
    processes::{self, Scope, SessionPath},
    project_error,
};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use serde::Deserialize;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "terminal",
    depends_on: &[],
    install,
};

fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route("/api/terminals", get(processes::list).post(launch))
        .route("/api/terminals/{tid}", post(interact))
        .route(
            "/api/projects/{pid}/terminals",
            get(processes::list).post(launch),
        )
        .route("/api/projects/{pid}/terminals/{tid}", post(interact))
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    workspace_id: Option<i64>,
    agent_id: i64,
    command: String,
}
async fn launch(
    State(state): State<Arc<AppState>>,
    Path(scope): Path<Scope>,
    Json(input): Json<Launch>,
) -> ApiResult {
    state.with_store(|s| {
        let spaces = s.available_workspaces(scope.pid).map_err(project_error)?;
        let ws = match (scope.pid, input.workspace_id) {
            (_, Some(id)) => spaces.iter().find(|w| w.id == id),
            (None, None) => spaces.first(),
            (Some(_), None) => return Err(api_error(StatusCode::BAD_REQUEST, "请选择工作目录")),
        }
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "未找到对应目录"))?;
        let policy = s.tool_policy(input.agent_id).map_err(agent_error)?;
        if !policy.run_command {
            return Err(api_error(StatusCode::FORBIDDEN, "请先授予助手命令权限"));
        }
        let rules = s.execution_rules(input.agent_id).map_err(agent_error)?;
        if !rules.execution.is_empty() {
            return Err(api_error(
                StatusCode::FORBIDDEN,
                "外部环境只允许一次性前台任务",
            ));
        }
        state
            .runs
            .tools
            .sessions
            .start(
                s.clone(),
                dogo_harness::tools::TerminalStart {
                    project: scope.pid,
                    workspace: ws.id,
                    agent: input.agent_id,
                    run: None,
                    root: &ws.root,
                    command: &input.command,
                    isolated: rules.sandbox,
                },
            )
            .map(Json)
            .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Interaction {
    action: String,
    #[serde(default)]
    input: String,
}

async fn interact(
    State(state): State<Arc<AppState>>,
    Path(path): Path<SessionPath>,
    Json(body): Json<Interaction>,
) -> ApiResult {
    if body.action != "input" {
        return processes::manage(&state, &path, &body.action);
    }
    state
        .runs
        .tools
        .sessions
        .write_input(path.pid, &path.tid, &body.input)
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}
