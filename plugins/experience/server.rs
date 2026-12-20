//! 只从已完成的记录生成草稿或固化角色。安装技能和授权仍由宿主处理。
use crate::api::{ApiResult, AppState, agent_error, api_error, database_error, validate_settings};
use crate::plugins::{PluginHost, PluginRouter, PluginSpec};
use axum::{
    Json,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{get, post},
};
use dogo_harness::agent::{AgentSettings, SettingsExt};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub const SPEC: PluginSpec = PluginSpec {
    id: "experience",
    depends_on: &[],
    install,
};
fn install(
    _: &Arc<AppState>,
    _: &mut PluginHost,
) -> Result<PluginRouter, Box<dyn std::error::Error>> {
    Ok(PluginRouter::new()
        .route(
            "/api/conversations/{id}/runs/{run}/skill",
            get(extract_skill),
        )
        .route(
            "/api/conversations/{id}/runs/{run}/graph/{node}/promote",
            post(promote),
        )
        .layer(DefaultBodyLimit::max(128 * 1024)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Promotion {
    name: String,
    revision: i64,
}

/// Only the local management API may materialize a completed role. Rebuild its
/// settings from the recorded profile, never from the transcript or caller.
async fn promote(
    State(state): State<Arc<AppState>>,
    Path((chat, run, node)): Path<(i64, i64, i64)>,
    Json(input): Json<Promotion>,
) -> ApiResult {
    let invalid = || {
        api_error(
            StatusCode::CONFLICT,
            "请选择已完成的临时助手，或刷新协作详情",
        )
    };
    let graph = state
        .with_store(|s| s.graph_view(chat, run))
        .map_err(database_error)?;
    let item = graph["nodes"]
        .as_array()
        .and_then(|list| {
            list.iter().find(|n| {
                n["id"] == node && n["status"] == "completed" && n["revision"] == input.revision
            })
        })
        .ok_or_else(invalid)?;
    let role = item["stage"]["temporary"]["role"]
        .as_str()
        .ok_or_else(invalid)?;
    let skills: std::collections::BTreeSet<String> =
        serde_json::from_value(item["skills"].clone()).map_err(|_| invalid())?;
    let mut settings = AgentSettings {
        name: input.name,
        model: item["model"].as_str().ok_or_else(invalid)?.into(),
        memory: String::new(),
        instructions: String::new(),
        tools: None,
        preferences: dogo_harness::agent::Preferences {
            role: role.to_owned(),
            skill_mode: if skills.is_empty() {
                dogo_harness::agent::SkillMode::Off
            } else {
                dogo_harness::agent::SkillMode::Pinned
            },
            skills,
            ..Default::default()
        },
    }
    .validate()
    .map_err(|e| api_error(StatusCode::BAD_REQUEST, e))?;
    validate_settings(&state, None, &mut settings)?;
    let agent = state
        .with_store(|s| s.insert_agent(&settings, Some((chat, run, node, input.revision))))
        .map_err(agent_error)?;
    state.runs.notify_changed(chat, run);
    Ok(Json(json!(agent)))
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
struct DraftQuery {
    #[serde(default)]
    format: DraftFormat,
}

async fn extract_skill(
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
        let nodes = state.with_store(|s| s.nodes(run)).map_err(database_error)?;
        if nodes.is_empty() || nodes.iter().any(|n| n.status != "completed") {
            return Err(invalid("需要一份完整、全部成功的协作流程"));
        }
        let stages = nodes.into_iter().map(|n| n.stage).collect::<Vec<_>>();
        let agents = state.with_store(|s| s.agents()).map_err(database_error)?;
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
    // 不把用户原话、命令参数和工具返回值复制到可安装的技能中。
    let mut text = format!(
        "---\nname: {name}\nversion: 1.0.0\ndescription: 复用任务 {run} 的操作步骤\n---\n\n# 目标\n\n请填写适用目标和前提条件。\n\n## 步骤\n\n"
    );
    let mut previous = String::new();
    let mut count = 0;
    for step in task["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["status"] == "completed" && s["kind"] != "model")
    {
        let label = match step["name"].as_str().unwrap_or_default() {
            "workflow_stage" => "分配工作并核对结果。".into(),
            "run_command" => "在隔离工作目录执行获准的验证命令，核对退出码和测试结果。".into(),
            "publish_files" => "确认审查通过后再写回，保留其他人的修改。".into(),
            "review_changes" => "对照用户目标复核候选变更，明确给出裁决。".into(),
            tool => format!("使用 {tool}，执行前核对输入和权限。"),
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
