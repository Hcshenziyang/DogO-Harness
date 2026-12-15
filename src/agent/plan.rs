//! Check plans independently of runtime permissions. Skill installation validates
//! the entire graph here. Only a running turn can resolve named collaborators.
use super::{AgentSummary, Stage};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    tasks: Vec<Value>,
}

#[derive(Clone)]
pub(crate) struct SkillPlan {
    stages: Vec<Stage>,
    members: Vec<(usize, String)>,
}

impl SkillPlan {
    pub fn from_skill(value: Value) -> Result<Self, String> {
        Self::parse(value, true)
    }

    /// 从成功记录导出可复用的分工，避免复制本机目录 ID、对话、命令和权限。
    /// 用与安装相同的解析器验证草稿，固定成员按唯一名称在使用时重新授权。
    pub(crate) fn draft(
        stages: &[Stage],
        agents: &[AgentSummary],
        workspace: Option<i64>,
    ) -> Result<String, String> {
        let mut tasks = Vec::new();
        for stage in stages {
            if stage.workspace_id.is_some() && stage.workspace_id != workspace {
                return Err("跨目录流程不能转为单目录技能，请用手动流程模板保存".into());
            }
            let mut task = serde_json::to_value(stage).map_err(|e| e.to_string())?;
            let fields = task.as_object_mut().unwrap();
            fields.remove("workspace_id");
            if let Some(id) = stage.agent_id {
                let agent = agents
                    .iter()
                    .find(|a| a.id == id)
                    .ok_or("固定助手已不存在")?;
                fields.remove("agent_id");
                fields.insert("member".into(), Value::String(agent.name.clone()));
            }
            if let Some(role) = fields.get_mut("temporary").and_then(Value::as_object_mut) {
                // 省略默认值，保留实际限制、角色技能和显式申请的能力。
                role.retain(|_, v| {
                    !(v == false || v == 0 || v == "" || v.as_array().is_some_and(Vec::is_empty))
                });
            }
            tasks.push(task);
        }
        let source = serde_json::json!({"tasks":tasks});
        Self::from_skill(source.clone())?.resolve(agents)?;
        serde_json::to_string_pretty(&source).map_err(|e| e.to_string())
    }

    pub fn from_model(value: Value) -> Result<Vec<Stage>, String> {
        Self::parse(value, false).map(|plan| plan.stages)
    }

    fn parse(value: Value, from_skill: bool) -> Result<Self, String> {
        let input: Input =
            serde_json::from_value(value).map_err(|e| format!("协作计划格式无效 · {e}"))?;
        if !(1..=8).contains(&input.tasks.len()) {
            return Err("流程应包含 1–8 个 tasks 步骤".into());
        }
        let mut stages = Vec::new();
        let mut members = Vec::new();
        for (i, item) in input.tasks.into_iter().enumerate() {
            let (stage, member) = Self::parse_stage(item, from_skill)
                .map_err(|e| format!("第 {} 步 · {e}", i + 1))?;
            if let Some(name) = member {
                members.push((i, name));
            }
            stages.push(stage);
        }
        Stage::graph(&stages)?;
        Ok(Self { stages, members })
    }

    fn parse_stage(mut item: Value, from_skill: bool) -> Result<(Stage, Option<String>), String> {
        let fields = item.as_object_mut().ok_or("步骤需要是对象")?;
        let member = if from_skill && let Some(value) = fields.remove("member") {
            let name = value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("固定成员名称不能为空")?;
            Some(name.to_owned())
        } else {
            None
        };
        if !fields.get("read_only").is_some_and(Value::is_boolean) {
            return Err("规划需要明确每项任务的只读设置".into());
        }
        // Only human-entered flows have the "join previous group" shortcut.
        // The planner must declare the prerequisites for every node.
        if !from_skill
            && (!fields.get("depends_on").is_some_and(Value::is_array)
                || fields.contains_key("parallel"))
        {
            return Err("自动规划只使用 depends_on 表示依赖，无依赖时填空数组".into());
        }
        // An authored or generated plan is confined to the current directory.
        if fields.contains_key("workspace_id") {
            return Err("请在手动流程中选择跨仓库任务".into());
        }
        let stage: Stage = serde_json::from_value(item).map_err(|e| e.to_string())?;
        if !from_skill
            && (stage.agent_id.is_some() == stage.temporary.is_some()
                || stage.agent_id.is_some_and(|id| id <= 0))
        {
            return Err("固定助手只填名册中的 agent_id。临时助手只填 temporary，删除 agent_id 字段。两者必须且只能选一个".into());
        }
        if !from_skill && stage.check.as_ref().is_some_and(|c| c.requires_command()) {
            return Err("模型计划不能请求命令验收，请在流程技能或手动编排中配置".into());
        }
        if !from_skill && stage.check.as_ref().is_some_and(|c| c.review_revisions > 0) {
            return Err("审查后自动返工须在流程技能或手动编排中显式开启".into());
        }
        stage.validate_form(member.is_some())?;
        Ok((stage, member))
    }

    pub fn resolve(&self, agents: &[AgentSummary]) -> Result<Vec<Stage>, String> {
        let mut stages = self.stages.clone();
        for (i, name) in &self.members {
            let mut matches = agents.iter().filter(|a| a.name == *name);
            let member = matches
                .next()
                .ok_or_else(|| format!("指定的固定助手「{name}」不存在或未授权"))?;
            if matches.next().is_some() {
                return Err(format!("固定助手「{name}」不唯一，请使用 agent_id"));
            }
            stages[*i].agent_id = Some(member.id);
        }
        Ok(stages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn member(id: i64) -> AgentSummary {
        AgentSummary {
            id,
            name: "editor".into(),
            role: "".into(),
            model: "local".into(),
            has_workflow: false,
        }
    }

    #[test]
    fn named_members_are_resolved_against_the_current_grants() {
        let plan = SkillPlan::from_skill(json!({"tasks":[
            {"member":"editor","task":"check","read_only":true},
            {"temporary":{"role":"critic"},"task":"evaluate","parallel":true,"read_only":true}
        ]}))
        .unwrap();
        assert!(plan.resolve(&[]).is_err());
        assert!(plan.resolve(&[member(3), member(4)]).is_err());
        let steps = plan.resolve(&[member(7)]).unwrap();
        assert_eq!(steps[0].agent_id, Some(7));
        assert_eq!(steps[1].agent_id, None);
        assert!(steps[1].parallel);
        assert_eq!(plan.resolve(&[member(4)]).unwrap()[0].agent_id, Some(4));
    }

    #[test]
    fn workflow_drafts_require_unambiguous_members_and_one_workspace() {
        let mut fixed = Stage::fixed(7, "核对".into());
        fixed.workspace_id = Some(12);
        let stages = [fixed];
        assert!(SkillPlan::draft(&stages, &[member(7)], Some(9)).is_err());
        assert!(SkillPlan::draft(&stages, &[member(7), member(8)], Some(12)).is_err());
        let text = SkillPlan::draft(&stages, &[member(7)], Some(12)).unwrap();
        assert!(!text.contains("workspace_id") && !text.contains("agent_id"));
        let plan = SkillPlan::from_skill(serde_json::from_str(&text).unwrap()).unwrap();
        assert_eq!(plan.resolve(&[member(99)]).unwrap()[0].agent_id, Some(99));
    }

    #[test]
    fn skill_validation_rejects_invalid_forms_before_dispatch() {
        for stage in [
            json!({"member":"a","agent_id":1}),
            json!({"agent_id":1,"temporary":{"role":"extra"}}),
            json!({"temporary":{"role":"writer","commands":true}}),
            json!({"temporary":{"role":"review","context_only":true,"independent_review":true}}),
            json!({"temporary":{"role":"writer","model":"cli/vendor"}}),
            json!({"agent_id":1,"workspace_id":2}),
            json!({"agent_id":1,"depends_on":[1]}),
            json!({"agent_id":1,"parallel":true}),
            json!({"temporary":{"role":"  "}}),
            json!({"temporary":{"role":"x","arbitrary":true}}),
        ] {
            let mut invalid = stage;
            invalid["task"] = json!("test");
            invalid["read_only"] = json!(true);
            assert!(
                SkillPlan::from_skill(json!({"tasks":[invalid]})).is_err(),
                "{invalid}"
            );
        }
        let stage =
            json!({"agent_id":1,"read_only":false,"task":"write","check":{"path":"../escape"}});
        assert!(SkillPlan::from_skill(json!({"tasks":[stage]})).is_err());
        let review = json!({"temporary":{"role":"review","independent_review":true},"read_only":false,"task":"review"});
        assert!(SkillPlan::from_skill(json!({"tasks":[review]})).is_err());
    }

    #[test]
    fn only_authored_text_steps_can_opt_into_review_revisions() {
        let mut plan = json!({"tasks":[{
            "temporary":{"role":"editor"},"task":"edit","depends_on":[],"read_only":false,
            "check":{"path":"chapter.md","review_revisions":1}
        }]});
        assert!(SkillPlan::from_skill(plan.clone()).is_ok());
        assert!(SkillPlan::from_model(plan.clone()).is_err());
        for capability in ["commands", "mcp", "ask_user"] {
            plan["tasks"][0]["temporary"] = json!({"role":"editor", (capability):true});
            assert!(SkillPlan::from_skill(plan.clone()).is_err());
        }
    }

    #[test]
    fn automatic_plans_require_explicit_dependencies_and_preserve_joins() {
        let mut task = json!({"agent_id":1,"task":"test","read_only":true});
        assert!(SkillPlan::from_model(json!({"tasks":[task]})).is_err());
        task["depends_on"] = json!([]);
        let mut review = task.clone();
        review["depends_on"] = json!([1, 2]);
        let plan = SkillPlan::from_model(json!({"tasks":[task,task,review]})).unwrap();
        assert_eq!(
            Stage::graph(&plan).unwrap(),
            vec![vec![], vec![], vec![0, 1]]
        );
        review["parallel"] = json!(true);
        assert!(SkillPlan::from_model(json!({"tasks":[task,task,review]})).is_err());
    }
}
