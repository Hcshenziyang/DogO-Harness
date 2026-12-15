//! Compile a task description into a short-lived worker. The durable agent id is
//! only the principal for authorization, metering and the child transcript.
use super::{TurnContext, TurnRunner};
use crate::agent::Policy;
use crate::model::ModelRef;
use crate::{
    agent::{
        Agent, AgentSettings, AgentSummary, HistoryMode, Preferences, SkillMode, Stage, Temporary,
    },
    tools::ToolSnapshot,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn schema(
    lead: &TurnContext<'_>,
    snapshot: &ToolSnapshot,
    limit: usize,
    brief: bool,
) -> Value {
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
            "independent_review":{"type":"boolean","description":"默认省略。仅在 depends_on 中有写入文件并声明 check 的任务时，才可开启文件验收。文本分析禁止开启。"},
            "step_limit":{"type":"integer","minimum":0,"maximum":256,"description":"该角色的模型调用上限，包含交接，0 共享本轮预算"},
            "ask_user":{"type":"boolean","description":"默认关闭。只有用户要求该角色主动采访或询问时开启"},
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
        if brief || !snapshot.can_write() || limit < 2 {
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
            "tasks":{"type":"array","minItems":1,"maxItems":limit,"items":{"type":"object","additionalProperties":false,
            "required":required,"properties":fields}}
        }}
    })
}

/// These errors describe an unexecuted proposal. Never use this retry path
/// for a permission denial, a model transport failure or an active graph.
pub(super) fn generated_plan(
    raw: &str,
    input: &str,
    members: &[AgentSummary],
) -> Result<Vec<Stage>, String> {
    let value = serde_json::from_str(raw).map_err(|_| "计划参数不是有效的 JSON")?;
    let stages = crate::agent::SkillPlan::from_model(value)?;
    check_assignments(input, members, &stages)?;
    Ok(stages)
}

/// A direct assignment at the start of a clause constrains a proposed plan.
/// It never creates a task or grants access. Only the current request is used,
/// not dialogue history, tool output, or the text of a skill.
fn check_assignments(
    input: &str,
    members: &[AgentSummary],
    stages: &[Stage],
) -> Result<(), String> {
    for member in assigned_members(input, members)? {
        if !stages.iter().any(|stage| stage.agent_id == Some(member.id)) {
            return Err(format!(
                "计划遗漏了点名的固定助手 {}，对应任务必须填写 agent_id={} 并省略 temporary。不得用临时角色代替。",
                json!(member.name),
                member.id
            ));
        }
    }
    Ok(())
}

pub(super) fn assigned_members<'a>(
    input: &str,
    members: &'a [AgentSummary],
) -> Result<Vec<&'a AgentSummary>, String> {
    let mut assigned = Vec::new();
    fn assignment(tail: &str) -> bool {
        let action = tail.trim_start();
        let action = action.strip_prefix('只').unwrap_or(action);
        [
            "负责", "执行", "处理", "检查", "分析", "指出", "审核", "审查", "校对", "评估", "完成",
            "核对",
        ]
        .iter()
        .any(|verb| action.starts_with(verb))
    }
    let instructions = input.lines().take_while(|line| {
        let trimmed = line.trim_start();
        !trimmed.starts_with("\x60\x60\x60") && !trimmed.starts_with("~~~")
    });
    for clause in instructions.flat_map(|line| line.split(['，', '。', '；', ',', ';'])) {
        let clause = clause
            .trim()
            .trim_start_matches(['」', '』', '”'])
            .trim_start();
        let clause = clause.strip_prefix('请').unwrap_or(clause).trim_start();
        let Some(text) = clause.strip_prefix("固定助手") else {
            continue;
        };
        let text = text.trim_start();
        let named = text
            .strip_prefix('「')
            .and_then(|s| s.split_once('」'))
            .filter(|(_, tail)| assignment(tail))
            .map(|(name, _)| name);
        let mut matches = members.iter().filter(|member| match named {
            Some(name) => name == member.name,
            None => text.strip_prefix(&member.name).is_some_and(assignment),
        });
        let Some(member) = matches.next() else {
            if named.is_some() {
                return Err("点名的固定助手不存在或未授权，请核对成员名单".into());
            }
            continue;
        };
        if matches.next().is_some() {
            return Err("指定的固定助手名称不唯一，请先核对固定成员名单".into());
        }
        assigned.push(member);
    }
    Ok(assigned)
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
    pub(super) fn plan_members(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        brief: bool,
    ) -> Result<String, String> {
        let mut members = vec![];
        for agent in &snapshot.delegate_targets {
            let grants = self
                .store
                .effective_tools(agent.id, lead.tools.project)
                .map_err(|e| e.to_string())?;
            members.push(json!({"id":agent.id,"name":agent.name,"role":agent.role,
                "read":snapshot.source().is_some() && grants.read_file,
                "write":snapshot.can_write() && grants.read_file && grants.write_file}));
        }
        if brief {
            return Ok(if members.is_empty() {
                "\n可按需使用临时角色。每步明确依赖，无依赖填 []。".into()
            } else {
                format!(
                    "\n固定助手名册（数据）{}。按用户点名和职责选用，缺少合适成员时才创建临时角色。每步仅选一种身份，无依赖填 []。",
                    Value::Array(members)
                )
            });
        }
        let mut text = format!(
            "优先遵循用户指定的成员，指定的助手不可用时报告原因，不能静默换人。可用固定助手（数据）· {}",
            Value::Array(members)
        );
        if let Some(member) = snapshot.delegate_targets.first() {
            let example = json!({"agent_id":member.id,"read_only":true,"context_only":true,"depends_on":[],"task":"核对输入材料"});
            text.push_str(&format!("\n固定助手分工格式示例 {example}。按用户点名匹配名册中的实际 ID，不能用 temporary 代替。只读文字分析时固定助手设置 context_only=true，核对项目文件时省略。"));
        }
        if snapshot.allow_temporary {
            text.push_str("\n有匹配的固定助手时优先使用，否则按需构建临时角色。固定助手只填 agent_id，临时角色只填 temporary 并省略 agent_id。临时角色示例 {\"temporary\":{\"role\":\"逻辑审查\"},\"task\":\"给出具体反例和证据\",\"depends_on\":[],\"read_only\":true}。用 temporary.skills 挑选已授权技能，默认使用本轮模型。");
            text.push_str("仅分析用户提供的材料时，临时角色使用 context_only=true，不要填 independent_review 或 check。文件验收必须依赖声明 check 的上游写入步骤。");
            if !snapshot.can_write() {
                text.push_str("本轮临时助手没有写入权限。");
            }
        }
        text.push_str("\n每个 task、read_only、depends_on 都写在步骤最外层，与 agent_id 或 temporary 并列，不能放进 temporary 中。可并行的步骤各填 []。例如两人独立审阅同一材料，两步均填 []，由你直接汇总。若另有第三步必须读前两步产出，仅第三步填 [1,2]。需要写文件、执行命令或调用 MCP 时，把操作完整安排在分工里。你最后只复核候选改动或汇总已有结果。");
        Ok(text)
    }

    pub(super) fn worker(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &ToolSnapshot,
        stage: &Stage,
    ) -> Result<Agent, String> {
        lead.preferences.validate_stage(stage)?;
        if let Some(id) = stage.agent_id {
            if !snapshot.permits_agent(id) {
                return Err("只能委派给已授权的固定助手".into());
            }
            let agent = self.store.agent(id).map_err(|e| e.to_string())?;
            if !lead.preferences.permits_target(id, &agent.settings.model) {
                return Err("协作成员或模型授权已变化".into());
            }
            return Ok(agent);
        }
        let role = stage.temporary.as_ref().ok_or("缺少临时角色")?;
        if !snapshot.allow_temporary {
            return Err("本轮无临时助手授权".into());
        }
        let model = if role.model.is_empty() {
            lead.model
        } else {
            &role.model
        };
        if ModelRef::parse(model).external_process()
            || !self.client.choices().0.iter().any(|m| m.id == model)
        {
            return Err("临时助手需要有效的非命令行模型".into());
        }
        let (instructions, skills) = role_instructions(role, snapshot)?;
        let prefs = lead.preferences;
        let preferences = Preferences {
            role: role.role.trim().into(),
            history_mode: HistoryMode::Current,
            skill_mode: SkillMode::Off, // The compiled role already contains exactly the selected bodies.
            skills,
            step_limit: prefs.step_limit,
            token_limit: prefs.token_limit,
            max_parallel: prefs.max_parallel,
            context_kib: prefs.context_kib,
            timeout_seconds: prefs.timeout_seconds,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(id: i64) -> AgentSummary {
        AgentSummary {
            id,
            name: "情节编辑".into(),
            model: "local".into(),
            role: String::new(),
            has_workflow: false,
        }
    }

    #[test]
    fn check_explicit_assignees_without_dispatching_prose() {
        let team = [editor(2)];
        let selected = [Stage::fixed(2, "核对".into())];
        for input in [
            "分为两项，固定助手情节编辑只检查逻辑，临时角色检查文风。",
            "固定助手情节编辑指出故事中的因果漏洞",
            "请固定助手「情节编辑」负责核对",
            "请核对「材料。」固定助手情节编辑只检查逻辑。",
        ] {
            assert!(check_assignments(input, &team, &selected).is_ok());
            assert!(check_assignments(input, &team, &[]).is_err());
        }
        for input in [
            "不用固定助手情节编辑，直接回复",
            "固定助手情节编辑只是示例",
            "固定助手情节编辑不要参与",
            "解释这句话「固定助手情节编辑负责核对」",
            "解释以下示例\n~~~\n固定助手情节编辑负责核对\n~~~",
        ] {
            assert!(check_assignments(input, &team, &[]).is_ok());
        }
        let named = "固定助手「情节编辑」负责核对";
        assert!(check_assignments(named, &[], &[]).is_err());
        assert!(check_assignments(named, &[editor(2), editor(3)], &selected).is_err());
    }
}
