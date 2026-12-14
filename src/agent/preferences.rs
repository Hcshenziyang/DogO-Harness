use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stage {
    pub agent_id: i64,
    pub task: String,
    #[serde(default)]
    pub read_only: bool,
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
    pub(crate) fn graph(plan: &[Stage]) -> Result<Vec<Vec<usize>>, &'static str> {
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

#[derive(Clone, PartialEq, Eq, Serialize)]
pub(crate) enum Workflow {
    Automatic,
    Fixed(Vec<Stage>),
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SkillMode {
    #[default]
    Auto,
    Off,
    Selected,
    Pinned,
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HistoryMode {
    #[default]
    Same,
    Dialogue,
    Current,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Preferences {
    pub role: String,
    pub effort: String,
    pub quick: bool,
    pub history_turns: usize,
    pub summarize: bool,
    pub project_notes: bool,
    pub personal_notes: bool,
    pub history_mode: HistoryMode,
    pub context_kib: usize,
    pub step_limit: usize,
    pub skill_mode: SkillMode,
    pub skills: BTreeSet<String>,
    pub teammates: Option<BTreeSet<i64>>,
    pub workflow: Vec<Stage>,
    pub auto_split: bool,
    pub verification: String,
    pub preview_only: bool,
    pub git_worktrees: bool,
    pub resolver: Option<i64>,
    pub max_depth: usize,
    pub max_parallel: usize,
    pub timeout_seconds: usize,
    pub token_limit: usize,
    pub share_dialogue: bool,
}

pub(crate) fn efforts(model: &str) -> &'static [&'static str] {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    if model.starts_with("omlx/") {
        return if name.contains("qwen") {
            &["off", "on"]
        } else {
            &[]
        };
    }
    if name.starts_with("deepseek-") {
        return &["off", "low", "high", "max"];
    }
    if model.starts_with("chatgpt/") || name.starts_with("gpt-5") || name.starts_with("gpt-6") {
        return &["low", "medium", "high"];
    }
    &[]
}

impl Preferences {
    pub(crate) fn plan(&self) -> Option<Workflow> {
        if self.auto_split {
            Some(Workflow::Automatic)
        } else if self.workflow.is_empty() {
            None
        } else {
            Some(Workflow::Fixed(self.workflow.clone()))
        }
    }

    pub(crate) fn effort_for(&self, model: &str) -> &str {
        if self.quick {
            efforts(model).first().copied().unwrap_or("")
        } else {
            &self.effort
        }
    }

    pub(crate) fn permits(&self, id: i64) -> bool {
        self.teammates.as_ref().is_none_or(|ids| ids.contains(&id))
    }

    /// 安装本机 CLI 不应扩大已有助手的自动委派范围。发给外部进程的任务需明确选择成员。
    pub(crate) fn permits_target(&self, id: i64, model: &str) -> bool {
        self.permits(id) && (self.teammates.is_some() || !model.starts_with("cli/"))
    }

    pub(crate) fn validate(&self, model: &str) -> Result<(), &'static str> {
        if !self.effort.is_empty() && !efforts(model).contains(&self.effort.as_str()) {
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
        if self.skills.len() > 128
            || self.skills.iter().any(|s| {
                let s = s.strip_prefix("global/").unwrap_or(s);
                s.is_empty()
                    || s.len() > 64
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err("技能名称需与目录一致，全局技能使用 global/名称");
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
        if self.workflow.len() > 8
            || self.workflow.iter().any(|s| {
                s.task.trim().is_empty()
                    || s.task.chars().count() > 2000
                    || !self.permits(s.agent_id)
            })
        {
            return Err("流程最多 8 步，请选择允许协作的助手并填写每步任务（最多 2000 字）");
        }
        Ok(())
    }
}
