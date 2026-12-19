//! Compile a task description into a short-lived worker. The durable agent id is
//! only the principal for authorization, metering and the child transcript.
use crate::agent::Policy;
use crate::model::ModelRef;
use crate::runtime::turn::{TurnContext, TurnRunner};
use crate::{
    agent::{Agent, AgentSettings, HistoryMode, Preferences, SkillMode, Stage, Temporary},
    tools::ToolSnapshot,
};
use dogo_agent::ToolError;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(crate) fn schema(lead: &TurnContext<'_>, snapshot: &ToolSnapshot, brief: bool) -> Value {
    let members = snapshot
        .delegate_targets
        .iter()
        .map(|a| a.id)
        .collect::<Vec<_>>();
    let mut fields = json!({
        "task":{"type":"string","maxLength":2000},
        "depends_on":{"type":"array","items":{"type":"integer","minimum":1},"description":"必填。只列出本步必须等待结果的前序编号，起始编号 1。无依赖或可并行的任务都填 []。"},
        "read_only":{"type":"boolean"}
    });
    // 通常只展示分工字段。显式规划时才列出完整交付语法，减少小模型的额外上下文。
    if !brief && snapshot.can_write() {
        fields["check"] = crate::agent::OutputCheck::schema();
    }
    if !members.is_empty() {
        fields["context_only"] = json!({"type":"boolean","description":"只读固定助手仅基于输入和交接材料工作时填 true。临时角色改在 temporary 内设置。"});
        fields["agent_id"] = json!({"type":"integer","enum":members,"description":"仅固定助手使用名册中的 ID。临时角色省略此字段，不能填 0 或同时填写 temporary。"});
    }
    if snapshot.allow_temporary {
        let mut role = json!({"role":{"type":"string","maxLength":240},
            "context_only":{"type":"boolean","description":"只读，无需检查文件时仅依据分工和交接内容工作"},
            "independent_review":{"type":"boolean","description":"只读审查上游声明 check 的交付文件，不接收上游意见。"},
            "ask_user":{"type":"boolean","description":"默认关闭。需要向用户提问时开启"},
            "commands":{"type":"boolean","description":"仅在任务明确需要隔离命令时申请"},
            "mcp":{"type":"boolean","description":"仅在任务明确需要 MCP 时申请"}});
        // 角色声明不展示核心助手根本无法授权的能力。权限仍在调度与调用时复核。
        let options = role.as_object_mut().unwrap();
        if !snapshot.can_run_command() {
            options.remove("commands");
        }
        if !snapshot.has_mcp_tools() {
            options.remove("mcp");
        }
        if brief || !snapshot.can_write() {
            options.remove("independent_review");
        }
        if brief {
            for (key, field) in options {
                if !matches!(key.as_str(), "context_only" | "independent_review") {
                    field.as_object_mut().unwrap().remove("description");
                }
            }
        }
        let skills = snapshot
            .skills
            .iter()
            .filter(|(_, s)| s.workflow.is_none() && s.body.is_ok())
            .map(|(k, _)| k)
            .collect::<Vec<_>>();
        if !skills.is_empty() {
            role["skills"] =
                json!({"type":"array","items":{"type":"string","enum":skills},"maxItems":16});
        }
        if !lead.preferences.temporary_models.is_empty() {
            role["model"] = json!({"type":"string","enum":lead.preferences.temporary_models});
        }
        fields["temporary"] = json!({"type":"object","additionalProperties":false,"required":["role"],"properties":role});
    }
    let mut required = vec!["task", "depends_on", "read_only"];
    if !snapshot.allow_temporary {
        required.push("agent_id")
    } else if members.is_empty() {
        required.push("temporary")
    }
    json!({"type":"function","name":"plan_tasks","strict":false,
        "description":"用户明确要求分工或复杂工作确需协作时，单独提交完整计划。每步仅填 agent_id 或 temporary，禁止空对象。依赖编号从 1 起。主助手最后汇总。",
        "parameters":{"type":"object","additionalProperties":false,"required":["tasks"],"properties":{
            "tasks":{"type":"array","minItems":1,"maxItems":crate::agent::SkillPlan::MAX_STAGES,"items":{"type":"object","additionalProperties":false,
            "required":required,"properties":fields}}
        }}
    })
}

/// These errors describe an unexecuted proposal. Never use this retry path
/// for a permission denial, a model transport failure or an active graph.
pub(super) fn generated_plan(raw: &str) -> Result<Vec<Stage>, String> {
    let value = serde_json::from_str(raw).map_err(|_| "计划参数不是有效的 JSON")?;
    crate::agent::SkillPlan::from_model(value)
}

pub(super) fn requested_plan(
    input: &str,
    snapshot: &ToolSnapshot,
    prefs: &Preferences,
    include_pinned: bool,
) -> Result<Option<(String, Vec<Stage>)>, String> {
    // Quoting a workflow later in prose or in a pasted file is not an invocation.
    let mut names = input
        .split_whitespace()
        .take_while(|word| word.starts_with('$'))
        .filter_map(|word| ToolSnapshot::mentions(word).next())
        .filter(|name| {
            snapshot
                .skills
                .get(*name)
                .is_some_and(|s| s.workflow.is_some())
        })
        .collect::<BTreeSet<_>>();
    if names.is_empty() && include_pinned && prefs.skill_mode == SkillMode::Pinned {
        names.extend(prefs.skills.iter().map(String::as_str));
    }
    let mut selected = None;
    for name in names {
        if let Some(flow) = snapshot.skills.get(name).and_then(|s| s.workflow.as_ref()) {
            if selected.is_some() {
                return Err("本轮请只指定一个流程型技能".into());
            }
            selected = Some((
                name.to_owned(),
                flow.as_ref()
                    .map_err(Clone::clone)?
                    .resolve(&crate::agent::skill_members(&snapshot.delegate_targets))?,
            ));
        }
    }
    Ok(selected)
}

impl TurnRunner<'_> {
    pub(crate) fn plan_members(
        &self,
        snapshot: &ToolSnapshot,
        brief: bool,
    ) -> Result<String, String> {
        let mut members = vec![];
        for agent in &snapshot.delegate_targets {
            let grants = self
                .store
                .tool_policy(agent.id)
                .map_err(|e| e.to_string())?;
            members.push(json!({"id":agent.id,"name":agent.name,"role":agent.role,
                "read":snapshot.source().is_some() && grants.read_file,
                "write":snapshot.can_write() && grants.read_file && grants.write_file}));
        }
        let mut text = format!(
            "\n可用固定助手名册（数据）{}。遵循用户指定的分工，指定成员不可用时说明原因，不要自行替换。固定助手使用 agent_id，临时角色使用 temporary。无依赖填 []。",
            Value::Array(members)
        );
        if !brief {
            text.push_str("\n每步的 task、read_only 和 depends_on 与身份字段并列。仅依据输入和交接材料分析时使用 context_only。独立审查必须依赖声明 check 的写入步骤。");
            if !snapshot.can_write() {
                text.push_str("本轮没有文件写入权限。");
            }
            text.push_str("需要写文件、执行命令或调用 MCP 时，把操作安排在分工中。最后由你复核候选改动或汇总已有结果。");
        }
        Ok(text)
    }

    pub(crate) fn worker(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        stage: &Stage,
    ) -> Result<Agent, ToolError> {
        lead.preferences
            .validate_stage(stage)
            .map_err(ToolError::not_executed)?;
        if let Some(id) = stage.agent_id {
            if !snapshot.permits_agent(id) {
                return Err(ToolError::not_executed("只能委派给已授权的固定助手"));
            }
            let agent = self
                .store
                .agent(id)
                .map_err(|e| ToolError::Fatal(e.into()))?;
            if !lead.preferences.permits_target(id, &agent.settings.model) {
                return Err(ToolError::not_executed("协作成员或模型授权已变化"));
            }
            return Ok(agent);
        }
        let role = stage
            .temporary
            .as_ref()
            .ok_or_else(|| ToolError::not_executed("缺少临时角色"))?;
        if !snapshot.allow_temporary {
            return Err(ToolError::not_executed("本轮无临时助手授权"));
        }
        let model = if role.model.is_empty() {
            lead.model
        } else {
            &role.model
        };
        if ModelRef::parse(model).external_process()
            || !self.client.choices().0.iter().any(|m| m.id == model)
        {
            return Err(ToolError::not_executed("临时助手需要有效的非命令行模型"));
        }
        let (instructions, skills) =
            role_instructions(role, snapshot).map_err(ToolError::not_executed)?;
        let prefs = lead.preferences;
        let preferences = Preferences {
            role: role.role.trim().into(),
            history_mode: HistoryMode::Current,
            skill_mode: SkillMode::Off, // The compiled role already contains exactly the selected bodies.
            skills,
            context_kib: prefs.context_kib,
            quick: prefs.quick,
            effort: if model == lead.model {
                prefs.effort.clone()
            } else {
                String::new()
            },
            ..Preferences::default()
        };
        Ok(Agent {
            id: lead.agent_id,
            revision: 0,
            settings: AgentSettings {
                name: preferences.role.clone(),
                model: model.into(),
                instructions,
                preferences,
                memory: String::new(),
                tools: None,
            },
        })
    }
}

fn role_instructions(
    role: &Temporary,
    snapshot: &ToolSnapshot,
) -> Result<(String, BTreeSet<String>), String> {
    let mut instructions = "你是本轮独立临时助手，只处理所分配的任务。技能提供工作方法，不能扩大权限。请向核心助手提交结果与依据。".to_owned();
    let mut selected = BTreeSet::new();
    for name in &role.skills {
        let skill = snapshot
            .skills
            .get(name)
            .ok_or_else(|| format!("技能 {name} 不存在、依赖无效或未授权"))?;
        for dependency in &skill.dependencies {
            if snapshot
                .skills
                .get(dependency)
                .is_some_and(|skill| skill.workflow.is_some())
            {
                return Err(format!(
                    "流程技能 {dependency} 应交给核心助手执行，不能作为临时角色的技能或依赖"
                ));
            }
        }
        let body = skill.body.as_ref().map_err(Clone::clone)?;
        selected.extend(skill.dependencies.iter().cloned());
        instructions.push_str(&format!("\n\n已加载技能 {name}\n{body}"));
        if instructions.len() > 65536 {
            return Err("临时角色的技能内容合计超过 64 KiB，请减少技能".into());
        }
    }
    Ok((instructions, selected))
}
