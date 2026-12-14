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
}

#[derive(Clone, PartialEq, Eq)]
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
    pub history_mode: HistoryMode,
    pub context_kib: usize,
    pub step_limit: usize,
    pub skill_mode: SkillMode,
    pub skills: BTreeSet<String>,
    pub teammates: Option<BTreeSet<i64>>,
    pub workflow: Vec<Stage>,
    pub auto_split: bool,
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
                s.is_empty()
                    || s.len() > 64
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err("技能名称需与工作区内的技能目录一致");
        }
        if self.workflow.first().is_some_and(|s| s.parallel) {
            return Err("第一项任务不能与前一项并行");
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
