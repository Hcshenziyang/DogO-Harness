use super::OutputCheck;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A role lives on a task node. It has no row in agents, memory, credentials or
/// permission identity of its own. All requested capabilities are upper bounds.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Temporary {
    pub role: String,
    pub skills: BTreeSet<String>,
    pub model: String,
    pub commands: bool,
    pub mcp: bool,
    pub ask_user: bool,
    pub context_only: bool,
    /// Review the candidate without seeing upstream assistants' explanations.
    pub independent_review: bool,
    pub step_limit: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<Temporary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<OutputCheck>,
    pub task: String,
    #[serde(default)]
    pub read_only: bool,
    /// 固定成员也可以只处理会话材料，不必为文字分析复制项目或调用工具。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_only: bool,
    /// True joins this task to the group immediately above it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parallel: bool,
    /// One-based references to earlier nodes. An explicit empty list means independent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<usize>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<i64>,
}

impl Stage {
    pub fn independent_review(&self) -> bool {
        self.temporary
            .as_ref()
            .is_some_and(|role| role.independent_review)
    }

    pub fn fixed(id: i64, task: String) -> Self {
        Self {
            agent_id: Some(id),
            task,
            temporary: None,
            check: None,
            read_only: false,
            context_only: false,
            parallel: false,
            depends_on: None,
            workspace_id: None,
        }
    }

    pub fn uses_only_context(&self) -> bool {
        self.context_only || self.temporary.as_ref().is_some_and(|r| r.context_only)
    }

    pub fn validate_form(&self, named: bool) -> Result<(), &'static str> {
        if self.context_only && (!self.read_only || self.temporary.is_some()) {
            return Err(
                "步骤的 context_only 仅用于只读固定成员，临时角色请填 temporary.context_only",
            );
        }
        if self.task.trim().is_empty() || self.task.chars().count() > 2000 {
            return Err("每项任务须填写 1–2000 字的说明");
        }
        if let Some(check) = &self.check {
            if self.read_only {
                return Err("只读步骤不能配置交付文件检查，请删除该步骤的 check 字段");
            }
            check.validate()?;
            if check.review_revisions > 0
                && self
                    .temporary
                    .as_ref()
                    .is_none_or(|role| role.commands || role.mcp || role.ask_user)
            {
                return Err("审查后自动返工只适用于未申请命令、MCP 或提问的临时执行者");
            }
        }
        match (self.agent_id, &self.temporary, named) {
            (Some(id), None, false) if id > 0 => Ok(()),
            (None, None, true) => Ok(()),
            (None, Some(role), false) => {
                if role.role.trim().is_empty()
                    || role.role.chars().count() > 240
                    || role.role.chars().any(char::is_control)
                {
                    return Err("临时助手的职责需为 1–240 字的单行文字");
                }
                if role.skills.len() > 16 || !role.skills.iter().all(|name| valid_skill(name)) {
                    return Err("临时助手最多加载 16 项有效技能");
                }
                if role.model.starts_with("cli/")
                    || (!role.model.is_empty() && role.model.trim().is_empty())
                {
                    return Err("临时助手需要有效的非命令行模型");
                }
                if self.read_only && (role.commands || role.mcp) {
                    return Err("只读临时助手不能请求命令或 MCP");
                }
                if role.context_only && !self.read_only {
                    return Err("仅使用交接内容的临时助手必须只读");
                }
                if role.independent_review && (!self.read_only || role.context_only) {
                    return Err("独立审查必须只读且能读取交付文件");
                }
                if role.step_limit > 256 {
                    return Err("临时助手的步数上限不能超过 256");
                }
                if self.check.is_some() && role.step_limit == 1 {
                    return Err("需要检查交付文件的角色至少要预留写入和交接两步");
                }
                Ok(())
            }
            _ => Err("每项任务必须且只能选择一个已授权的固定助手或临时角色"),
        }
    }

    pub fn graph(plan: &[Stage]) -> Result<Vec<Vec<usize>>, &'static str> {
        let mut graph: Vec<Vec<usize>> = vec![];
        let mut start = 0;
        for (i, s) in plan.iter().enumerate() {
            let deps = if let Some(ref refs) = s.depends_on {
                if s.parallel
                    || refs.iter().any(|n| *n == 0 || *n > i)
                    || refs.iter().collect::<BTreeSet<_>>().len() != refs.len()
                {
                    return Err("依赖只能指向更早的任务，不可重复，也不可同时指定并行组");
                }
                start = i;
                refs.iter().map(|n| n - 1).collect()
            } else if s.parallel {
                graph.get(start).ok_or("首项不能并行")?.clone()
            } else {
                start = i;
                (0..i).collect()
            };
            graph.push(deps);
        }
        Ok(graph)
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum Workflow {
    Automatic,
    Fixed(Vec<Stage>),
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillMode {
    #[default]
    Auto,
    Off,
    Selected,
    Pinned,
}

pub fn valid_skill(name: &str) -> bool {
    crate::catalog::valid(name.strip_prefix("global/").unwrap_or(name))
}
