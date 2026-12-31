//! 共用调度工具的参数声明。运行中分派绑定讨论编号，目标调整必须显式选中执行者。
use super::super::{PermissionMode, dialogue};
use super::{Result, Value, json};
use serde::Deserialize;

const OPERATIONS: &[(&str, &str)] = &[
    (
        "send_message",
        "向指定执行者补充必要背景。在下一次请求前传达，不能用来更改用户目标。",
    ),
    (
        "update_assignment",
        "已确认需要变更指定执行者的目标或约束。针对 main 时会使当前推理失效。",
    ),
    (
        "request_report",
        "获取指定执行者最近的状态和进度摘要，不改变分工。",
    ),
    (
        "pause_agent",
        "让指定执行者在安全边界暂停，其他分工和讨论继续。",
    ),
    ("resume_agent", "恢复指定的已暂停执行者。"),
    ("stop_agent", "仅停止指定分工，保留已发生的操作。"),
    (
        "adjust_resources",
        "调整指定执行者后续请求使用的模型或思考强度，受授权来源和权限限制。",
    ),
];

fn tool(name: &str, desc: &str, fields: Value, required: &[&str]) -> Value {
    json!({"type":"function","name":name,"description":desc,"strict":false,
        "parameters":{"type":"object","additionalProperties":false,"properties":fields,"required":required}})
}

pub(super) fn definitions(learn: bool, known: bool) -> Vec<Value> {
    let text = json!({"type":"string"});
    let answer = json!({"type":"string","description":"本次讨论的公开答复"});
    let reason = json!({"type":"string","description":"可公开的简短判断依据"});
    let board = super::board_schema();
    let assignment = json!({"message":{"type":"string","description":"独立目标和必要背景，执行者看不到主线私有上下文"},"reason":reason,
        "mode":{"type":"string","enum":["read_only","workspace"],"description":"默认 read_only；只读可检索、读文件和查询获准的 Git 工作树。workspace 可在具名副本操作授权文件，明确分配 run_command 和 read_file 后可在一次性副本运行前台命令。"},
        "workspace_id":{"type":"string","description":"选已有工作区编号，默认 shared。与 workspace 二选一。"},
        "workspace":super::super::workspaces::kind_schema(),
        "groups":dialogue::tools::groups_schema(),
        "report_instructions":{"type":"string","description":"由调度者决定的汇报要求，包括格式、详略、依据、分歧或阻碍等，按需填写。"},
        "model":text,"effort":text,"batches":{"type":"integer","minimum":1,"maximum":64},
        "progress":{"type":"string","description":"启动后可对用户展示的简短进度"}});
    let mut spawn = assignment.clone();
    spawn["board"] = board.clone();
    let mut out = vec![
        tool(
            "respond_to_discussion",
            "答复这条发言。如实说明已核实的范围。",
            json!({
                "answer":answer,"reason":reason,"board":board,
                "instruction":{"type":"string","description":"仅用于已确认的主执行目标变更。会中断主执行推理，其他情况请省略。"},
                "revisit_after":{"type":"integer","minimum":1,"maximum":1024,"description":"再完成多少个主执行工具批次后唤醒复查"}
            }),
            &["answer", "reason"],
        ),
        tool(
            "spawn_agent",
            "异步新开独立执行 Agent，完成后自动回传本讨论。可并行，不打断其他执行者。",
            spawn.clone(),
            &["message", "reason"],
        ),
        tool(
            "read_agent_report",
            "按需读取这条讨论的已交付报告。section 可选 more 中的字段，默认 report，数组以 JSON 文本返回。offset 按字符计，使用 next_offset 继续。",
            json!({"agent_id":{"type":"integer"},"section":{"type":"string","enum":super::reports::SECTIONS},"offset":{"type":"integer","minimum":0}}),
            &["agent_id"],
        ),
        tool(
            "list_agents",
            "查看本次运行的执行者、分工和真实状态。",
            json!({}),
            &[],
        ),
    ];
    // 与普通调度共享分工、组织、记忆等能力。运行中沿用当前控制身份；只能分派独立执行或定向调整已有执行。
    for definition in dialogue::tools::definitions(learn, known) {
        let name = definition["name"].as_str().unwrap_or_default();
        match name {
            "execute_agent" | "assign_agent" | "review_agent" => {
                let mut spec = spawn.clone();
                let description = if name == "review_agent" {
                    spec["mode"]["enum"] = json!(["read_only"]);
                    "独立只读复核，结果回到这条讨论。"
                } else {
                    "为当前讨论异步创建独立文件分工，等同 spawn_agent。"
                };
                out.push(tool(name, description, spec, &["message"]));
            }
            "parallel_agents" => out.push(tool(
                name,
                "同时创建多项互不依赖的独立分工，结果合并回传当前讨论。",
                json!({
                    "jobs":{"type":"array","minItems":1,"maxItems":8,
                        "items":{"type":"object","additionalProperties":false,
                            "required":["message"],"properties":assignment}},
                    "reason":reason,"board":board
                }),
                &["jobs"],
            )),
            "adjust_resources" => {}
            "remember_and_reply" => {
                let mut spec = definition;
                spec["description"] = json!("为这条讨论暂存经验并答复，不结束其他分工。");
                out.push(spec);
            }
            _ => out.push(definition),
        }
    }
    out.extend(super::super::workspaces::definitions());
    for &(name, description) in OPERATIONS {
        let mut fields = json!({"agent_id":{"type":"string","description":"从 agents 精确选择 main 或数字编号"},
            "message":text,"reason":reason,"answer":answer});
        if name == "adjust_resources" {
            fields["model"] = text.clone();
            fields["effort"] = text.clone();
        }
        let mut required = vec!["agent_id", "reason"];
        if matches!(name, "send_message" | "update_assignment") {
            required.push("message");
        }
        out.push(tool(name, description, fields, &required));
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    message: String,
    reason: Option<String>,
    mode: Option<PermissionMode>,
    progress: Option<String>,
    report_instructions: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    batches: Option<usize>,
    groups: Option<Value>,
    workspace: Option<Value>,
    workspace_id: Option<String>,
}

pub(super) fn jobs(name: &str, mut args: Value) -> Result<Vec<Value>> {
    let reason = args["reason"]
        .as_str()
        .unwrap_or("调度 Agent 选择独立分派")
        .to_owned();
    if let Some(obj) = args.as_object_mut() {
        obj.remove("board");
    }
    let jobs = if name == "parallel_agents" {
        if args
            .as_object()
            .is_none_or(|o| o.keys().any(|k| !matches!(k.as_str(), "jobs" | "reason")))
        {
            return Err("并行分派含未声明字段".into());
        }
        args["jobs"].as_array().ok_or("缺少分工")?.clone()
    } else {
        vec![args]
    };
    if !(1..=8).contains(&jobs.len()) {
        return Err("一次可分派一至八项独立工作".into());
    }
    jobs.into_iter()
        .map(|raw| {
            let job: Assignment = serde_json::from_value(raw)?;
            let mode = job.mode.unwrap_or(PermissionMode::ReadOnly);
            let batches = job.batches.unwrap_or(8);
            if job.message.trim().is_empty()
                || job
                    .report_instructions
                    .as_ref()
                    .is_some_and(|s| s.len() > 8192)
                || job.message.len() > 8192
                || job.reason.as_deref().unwrap_or(&reason).len() > 2048
                || job.progress.as_ref().is_some_and(|s| s.len() > 1024)
                || !(1..=64).contains(&batches)
                || !matches!(mode, PermissionMode::ReadOnly | PermissionMode::Workspace)
                || (name == "review_agent" && mode != PermissionMode::ReadOnly)
            {
                return Err("分工、批次或权限无效".into());
            }
            let mut spec = json!({
                "workspace":job.workspace,"workspace_id":job.workspace_id,
                "message":job.message, "reason":job.reason.unwrap_or_else(|| reason.clone()),
                "mode":mode, "batches":batches, "progress":job.progress,
                "model":job.model, "effort":job.effort, "groups":job.groups,
                "report_instructions":job.report_instructions
            });
            if let Some(map) = spec.as_object_mut() {
                map.retain(|_, value| !value.is_null());
            }
            // 后续绑定工作区时还要写入宿主生成的编号和类型。
            if dogo_ai::encoded_len(&spec)? > 32 * 1024 - 128 {
                return Err("分工参数超出存储容量".into());
            }
            Ok(spec)
        })
        .collect()
}

pub(super) fn command(name: &str, args: &Value) -> Result<(String, Value)> {
    if !OPERATIONS.iter().any(|(key, _)| *key == name)
        || args.as_object().is_none_or(|v| {
            v.keys().any(|k| {
                !(matches!(k.as_str(), "agent_id" | "message" | "answer" | "reason")
                    || name == "adjust_resources" && matches!(k.as_str(), "model" | "effort"))
            })
        })
    {
        return Err("没有此项调度能力或参数无效".into());
    }
    let id = match &args["agent_id"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return Err("需要目标执行者编号".into()),
    };
    let message = args["message"].as_str().unwrap_or_default();
    if message.len() > 8192
        || (matches!(name, "send_message" | "update_assignment") && message.trim().is_empty())
        || (name == "adjust_resources"
            && args["model"].as_str().is_none()
            && args["effort"].as_str().is_none())
    {
        return Err("缺少有效的目标调整或消息".into());
    }
    let mut command = args.clone();
    command["action"] = json!(name);
    Ok((id, command))
}
