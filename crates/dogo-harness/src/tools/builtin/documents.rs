//! 技能读取独立于记忆插件，执行前重新核实技能及依赖授权。
use super::{Access, Builtin, Call, Effect, Output};
use crate::{agent::Policy, tools::outcome::fatal};
use dogo_agent::ToolError;
use serde::Deserialize;
use serde_json::json;
use tokio::task::block_in_place;

pub(super) const LOAD_SKILL: Builtin = Builtin {
    name: "load_skill",
    access: Access::Skill,
    effect: Effect::ReadDocument,
    description: "按名称加载已授权的技能说明，相关任务开始时先读取。",
    parameters: |s| {
        json!({
            "type":"object","properties":{"name":{"type":"string","enum":s.loadable_skills().map(|(name, _)| name).collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false
        })
    },
    invoke: |cx| Box::pin(cx.load_skill()),
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
}

impl Call<'_> {
    async fn load_skill(self) -> Result<Output, ToolError> {
        let Document { name } = self.parse()?;
        let skill = self
            .snapshot
            .loadable_skills()
            .find_map(|(key, skill)| (*key == name).then_some(skill))
            .ok_or_else(|| ToolError::not_executed("未发现或未授权该技能"))?;
        let prefs = block_in_place(|| self.tools.store.agent_preferences(self.tools.agent_id))
            .map_err(fatal)?;
        if !skill.permitted_by(&name, |id| prefs.permits_skill(id)) {
            return Err(ToolError::not_executed("技能或其依赖的授权已撤销"));
        }
        skill
            .body
            .clone()
            .map(Output::Text)
            .map_err(ToolError::failed)
    }
}
