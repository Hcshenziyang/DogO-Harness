use super::{ApiError, ApiResult, AppState, api_error, database_error};
use axum::{Json, extract::State, http::StatusCode};
use dogo_storage::workspace::normalize_root;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub(super) fn store_error(error: rusqlite::Error) -> ApiError {
    match error {
        rusqlite::Error::QueryReturnedNoRows => api_error(StatusCode::NOT_FOUND, "项目不存在"),
        other => database_error(other),
    }
}

pub(super) async fn list(State(state): State<Arc<AppState>>) -> ApiResult {
    let projects = state
        .with_store(|store| store.projects())
        .map_err(database_error)?;
    Ok(Json(json!({ "projects": projects })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateProject {
    name: String,
    workspace_root: Option<String>,
}

pub(super) async fn create(
    State(state): State<Arc<AppState>>,
    Json(input): Json<CreateProject>,
) -> ApiResult {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(api_error(StatusCode::BAD_REQUEST, "请输入项目名称"));
    }
    let project = state.with_store(|store| {
        let root = input
            .workspace_root
            .as_deref()
            .map(normalize_root)
            .transpose()
            .map_err(|error| api_error(StatusCode::BAD_REQUEST, error))?;
        store
            .create_project(name, root.as_deref())
            .map_err(database_error)
    })?;
    Ok(Json(json!(project)))
}

#[derive(Deserialize)]
pub(super) struct WorkspaceInput {
    root: String,
}

pub(super) async fn workspaces(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> ApiResult {
    let workspaces = state
        .with_store(|store| store.project_workspaces(id))
        .map_err(store_error)?;
    Ok(Json(json!({"workspaces":workspaces})))
}

pub(super) async fn attach(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<i64>,
    Json(input): Json<WorkspaceInput>,
) -> ApiResult {
    let root = normalize_root(&input.root).map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    let workspace = state
        .with_store(|store| store.attach_workspace(id, &root))
        .map_err(store_error)?;
    Ok(Json(json!({"id":workspace,"root":root})))
}

#[derive(Deserialize)]
pub(super) struct SkillQuery {
    name: Option<String>,
}

pub(super) async fn global_skills(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<SkillQuery>,
) -> ApiResult {
    use dogo_harness::tools::skills::catalog;
    tokio::task::block_in_place(|| {
        catalog(state.runs.tools.global_skills()?, query.name.as_deref())
    })
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

pub(super) async fn change_global_skill(
    State(state): State<Arc<AppState>>,
    Json(input): Json<dogo_harness::tools::skills::Change>,
) -> ApiResult {
    use dogo_harness::tools::skills::change;
    tokio::task::block_in_place(|| change(state.runs.tools.global_skills()?, input))
        .map(Json)
        .map_err(|e| api_error(StatusCode::CONFLICT, e))
}

pub(super) async fn skills(
    axum::extract::Query(query): axum::extract::Query<SkillQuery>,
    State(state): State<Arc<AppState>>,
    axum::extract::Path((id, workspace)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    let space = state
        .with_store(|s| s.project_workspaces(id))
        .map_err(store_error)?
        .into_iter()
        .find(|w| w.id == workspace)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "工作空间已解除关联"))?;
    tokio::task::block_in_place(|| {
        dogo_harness::tools::skills::catalog(
            &dogo_harness::tools::skills::Library::project(space.root),
            query.name.as_deref(),
        )
    })
    .map(Json)
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

pub(super) async fn change_skill(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, workspace)): axum::extract::Path<(i64, i64)>,
    Json(input): Json<dogo_harness::tools::skills::Change>,
) -> ApiResult {
    state.with_store(|store| {
        let space = store
            .project_workspaces(pid)
            .map_err(store_error)?
            .into_iter()
            .find(|w| w.id == workspace)
            .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "目录已解除关联"))?;
        dogo_harness::tools::skills::change(
            &dogo_harness::tools::skills::Library::project(space.root),
            input,
        )
        .map(Json)
        .map_err(|e| api_error(StatusCode::CONFLICT, e))
    })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum DraftFormat {
    #[default]
    Steps,
    Workflow,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DraftQuery {
    #[serde(default)]
    format: DraftFormat,
}

pub(super) async fn extract_skill(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((chat, run)): axum::extract::Path<(i64, i64)>,
    axum::extract::Query(query): axum::extract::Query<DraftQuery>,
) -> ApiResult {
    let history = state
        .with_store(|s| s.runs(chat, true))
        .map_err(database_error)?;
    let task = history
        .iter()
        .find(|v| v["id"] == run && v["status"] == "succeeded")
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "仅可从成功任务生成技能"))?;
    if matches!(query.format, DraftFormat::Workflow) {
        let invalid = |message: &str| api_error(StatusCode::CONFLICT, message);
        let nodes = state.store.nodes(run).map_err(database_error)?;
        if nodes.is_empty() || nodes.iter().any(|n| n.status != "completed") {
            return Err(invalid("需要一份完整、全部成功的协作流程"));
        }
        let stages = nodes.into_iter().map(|n| n.stage).collect::<Vec<_>>();
        let agents = state.store.agents().map_err(database_error)?;
        let plan = dogo_harness::agent::SkillPlan::draft(
            &stages,
            &dogo_harness::agent::skill_members(&agents),
            task["workspace_id"].as_i64(),
        )
        .map_err(|e| invalid(&e))?;
        let name = format!("workflow-{run}");
        let body = format!(
            "---\nname: {name}\nversion: 1.0.0\ndescription: 复用 {count} 步协作流程\n---\n\n```dogo-workflow\n{plan}\n```\n",
            count = stages.len()
        );
        if body.len() > 65536 {
            return Err(invalid("流程超过技能文件的 64 KiB 限制，请精简后手动编排"));
        }
        return Ok(Json(
            json!({"name":name,"workspace_id":task["workspace_id"],"body":body}),
        ));
    }
    let name = format!("task-{run}");
    let goal = task["message"]
        .as_str()
        .unwrap_or_default()
        .split_whitespace()
        .take(48)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect::<String>();
    let mut text = format!(
        "---\nname: {name}\nversion: 1.0.0\ndescription: 复用任务 {run} 的操作步骤\n---\n\n# 目标\n\n{goal}\n\n## 步骤\n\n"
    );
    let mut previous = String::new();
    let mut count = 0;
    for step in task["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["status"] == "completed" && s["kind"] != "model")
    {
        let detail = step["detail"]
            .as_str()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .unwrap_or_default();
        let label = match step["name"].as_str().unwrap_or_default() {
            "workflow_stage" => format!(
                "分配工作并核对结果。{}",
                detail["task"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(200)
                    .collect::<String>()
            ),
            "run_command" => "在隔离工作目录执行获准的验证命令，核对退出码和测试结果。".into(),
            "publish_files" => "确认审查通过后再写回，保留其他人的修改。".into(),
            "review_changes" => "对照用户目标复核候选变更，明确给出裁决。".into(),
            tool => format!(
                "使用 {tool} {}。",
                detail["path"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(240)
                    .collect::<String>()
            ),
        };
        if label != previous {
            count += 1;
            text.push_str(&format!("{count}. {label}\n"));
            previous = label;
        }
        if count >= 40 {
            break;
        }
    }
    text.push_str(&format!(
        "{}. 复核交付结果，标明尚未验证的项目。\n",
        count + 1
    ));
    Ok(Json(
        json!({"name":name,"workspace_id":task["workspace_id"],"body":text}),
    ))
}

pub(super) async fn detach(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((id, workspace)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    if !state
        .with_store(|store| store.detach_workspace(id, workspace))
        .map_err(database_error)?
    {
        return Err(api_error(StatusCode::NOT_FOUND, "工作空间未关联"));
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Notes {
    revision: i64,
    body: String,
}
pub(super) async fn notes(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(pid): axum::extract::Path<i64>,
) -> ApiResult {
    state
        .with_store(|s| s.notebook(pid))
        .map(Json)
        .map_err(store_error)
}
pub(super) async fn save_notes(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(pid): axum::extract::Path<i64>,
    Json(input): Json<Notes>,
) -> ApiResult {
    if input.body.len() > 16384 {
        return Err(api_error(StatusCode::BAD_REQUEST, "项目笔记最多 16 KiB"));
    }
    state
        .with_store(|s| s.save_notebook(pid, input.revision, &input.body))
        .map_err(store_error)?
        .map(Json)
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "笔记已更新，请重新打开后合并"))
}

pub(super) async fn terminals(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(pid): axum::extract::Path<i64>,
) -> ApiResult {
    Ok(Json(state.runs.tools.sessions.list(pid)))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Launch {
    workspace_id: i64,
    agent_id: i64,
    command: String,
}
pub(super) async fn launch(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(pid): axum::extract::Path<i64>,
    Json(input): Json<Launch>,
) -> ApiResult {
    state.with_store(|s| {
        let ws = s
            .project_workspaces(pid)
            .map_err(store_error)?
            .into_iter()
            .find(|w| w.id == input.workspace_id)
            .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "未找到对应目录"))?;
        let policy = s
            .effective_tools(input.agent_id, Some(pid))
            .map_err(store_error)?;
        if !policy.run_command {
            return Err(api_error(StatusCode::FORBIDDEN, "请先授予项目命令权限"));
        }
        let rules = s
            .project_rules(input.agent_id, Some(pid))
            .map_err(store_error)?;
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
                    project: pid,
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
pub(super) struct Terminal {
    action: String,
    #[serde(default)]
    input: String,
}
pub(super) async fn terminal_action(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, id)): axum::extract::Path<(i64, String)>,
    Json(body): Json<Terminal>,
) -> ApiResult {
    state
        .runs
        .tools
        .sessions
        .control(pid, &id, None, &body.action, &body.input)
        .map(Json)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))
}

pub(super) async fn permissions(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, agent)): axum::extract::Path<(i64, i64)>,
) -> ApiResult {
    state.with_store(|s| {
        s.project(pid).map_err(store_error)?;
        let effective = s
            .effective_tools(agent, Some(pid))
            .map_err(database_error)?;
        let rules = s.project_rules(agent, Some(pid)).map_err(database_error)?;
        let grants = s.grants(pid, agent).map_err(database_error)?;
        Ok(Json(
            json!({"rules":rules,"effective":effective,"grants":grants}),
        ))
    })
}
pub(super) async fn permissions_update(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, agent)): axum::extract::Path<(i64, i64)>,
    Json(mut rules): Json<dogo_storage::ProjectRules>,
) -> ApiResult {
    dogo_harness::tools::guest::validate(&rules)
        .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    if rules.allow_commands.len() > 64
        || rules.allow_commands.iter().any(|s| {
            s.trim() != s || s.is_empty() || s.len() > 1024 || s.chars().any(char::is_control)
        })
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "请逐行填写完整命令，最多 64 条",
        ));
    }
    rules.allow_commands.sort();
    rules.allow_commands.dedup();
    if !state
        .with_store(|s| s.set_rules(agent, pid, rules))
        .map_err(database_error)?
    {
        return Err(api_error(
            StatusCode::CONFLICT,
            "项目权限已更新，请重新加载",
        ));
    }
    permissions(State(state), axum::extract::Path((pid, agent))).await
}
pub(super) async fn revoke(
    State(state): State<Arc<AppState>>,
    axum::extract::Path((pid, agent, grant)): axum::extract::Path<(i64, i64, i64)>,
) -> ApiResult {
    let revoked = state
        .with_store(|s| s.revoke_grant(pid, agent, grant))
        .map_err(database_error)?;
    Ok(Json(json!({"revoked":revoked})))
}
