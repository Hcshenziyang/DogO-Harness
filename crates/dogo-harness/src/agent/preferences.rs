use super::{Preferences, SkillMode, Stage, Temporary, Workflow};
use crate::model::ModelRef;
use dogo_skills::valid_skill;

/// 跨越模型、助手和技能的执行策略。恢复或写回时用最新的偏好再次判定。
pub trait Policy {
    fn validate_stage(&self, stage: &Stage) -> Result<(), &'static str>;
    fn permits_role(&self, role: &Temporary) -> bool;
    fn permits_skill(&self, name: &str) -> bool;
    fn plan(&self) -> Option<Workflow>;
    fn effort_for(&self, model: &str) -> &str;
    fn permits(&self, id: i64) -> bool;
    fn permits_target(&self, id: i64, model: &str) -> bool;
    fn validate(&self, model: &str) -> Result<(), &'static str>;
}

impl Policy for Preferences {
    fn validate_stage(&self, stage: &Stage) -> Result<(), &'static str> {
        stage.validate_form(false)?;
        if stage.agent_id.is_some_and(|id| !self.permits(id)) {
            return Err("未授权指定的固定助手");
        }
        if let Some(role) = &stage.temporary {
            if !self.allow_temporary {
                return Err("核心助手未开启临时助手");
            }
            if !role.model.is_empty() && !self.temporary_models.contains(&role.model) {
                return Err("临时助手模型不在授权清单中，留空可跟随本轮模型");
            }
        }
        Ok(())
    }

    fn permits_role(&self, role: &Temporary) -> bool {
        self.allow_temporary
            && (role.model.is_empty() || self.temporary_models.contains(&role.model))
            && role.skills.iter().all(|name| self.permits_skill(name))
    }

    /// 项目技能可随项目自动发现。全局目录跨项目共享，必须由助手显式绑定。
    fn permits_skill(&self, name: &str) -> bool {
        match self.skill_mode {
            SkillMode::Off => false,
            SkillMode::Auto if !name.starts_with("global/") => true,
            _ => self.skills.contains(name),
        }
    }

    fn plan(&self) -> Option<Workflow> {
        if self.auto_split {
            Some(Workflow::Automatic)
        } else if self.workflow.is_empty() {
            None
        } else {
            Some(Workflow::Fixed(self.workflow.clone()))
        }
    }

    fn effort_for(&self, model: &str) -> &str {
        if self.quick {
            ModelRef::parse(model)
                .efforts()
                .first()
                .copied()
                .unwrap_or("")
        } else {
            &self.effort
        }
    }

    fn permits(&self, id: i64) -> bool {
        self.teammates.as_ref().is_none_or(|ids| ids.contains(&id))
    }

    /// 安装本机 CLI 不应扩大已有助手的自动委派范围。发给外部进程的任务需明确选择成员。
    fn permits_target(&self, id: i64, model: &str) -> bool {
        self.permits(id) && (self.teammates.is_some() || !ModelRef::parse(model).external_process())
    }

    fn validate(&self, model: &str) -> Result<(), &'static str> {
        if !self.effort.is_empty()
            && !ModelRef::parse(model)
                .efforts()
                .contains(&self.effort.as_str())
        {
            return Err("请为所选模型重新选择思考强度");
        }
        if self.role.chars().count() > 240
            || self.step_limit > 256
            || self.history_turns > 200
            || (self.context_kib != 0 && !(8..=4096).contains(&self.context_kib))
        {
            return Err(
                "职责最多 240 字，历史最多 200 轮，上下文 8–4096 KiB，模型步骤最多 256。填 0 使用默认值",
            );
        }
        if self.skills.len() > 128 || !self.skills.iter().all(|s| valid_skill(s)) {
            return Err("技能名称需与目录一致，全局技能使用 global/名称");
        }
        if self.temporary_models.len() > 32
            || self
                .temporary_models
                .iter()
                .any(|m| m.trim().is_empty() || ModelRef::parse(m).external_process())
        {
            return Err("临时助手仅可使用明确授权的非命令行模型，最多选择 32 个");
        }
        if self.verification.len() > 4096 || self.verification.contains('\0') {
            return Err("验证命令无效或超过 4096 字节");
        }
        if self.workflow.first().is_some_and(|s| s.parallel) {
            return Err("第一项任务不能与前一项并行");
        }
        if self
            .resolver
            .is_some_and(|id| !self.permits(id) || self.verification.trim().is_empty())
        {
            return Err("冲突解决助手必须属于授权成员，并配置写回前验证命令");
        }
        Stage::graph(&self.workflow)?;
        if self.max_depth > 3
            || self.timeout_seconds > 86400
            || self.max_parallel > 16
            || self.token_limit > 100_000_000
        {
            return Err("协作深度最多 3，限时最多一天，并发最多 16，Token 预算最多一亿");
        }
        if self.workflow.len() > 8 {
            return Err("流程最多 8 步");
        }
        for stage in &self.workflow {
            self.validate_stage(stage)?;
        }
        Ok(())
    }
}
