use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// A role lives on a task node. It has no row in agents, memory, credentials or
/// permission identity of its own. All requested capabilities are upper bounds.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Temporary {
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

impl Temporary {
    pub(crate) fn permitted_by(&self, prefs: &Preferences) -> bool {
        prefs.allow_temporary
            && (self.model.is_empty() || prefs.temporary_models.contains(&self.model))
            && self.skills.iter().all(|name| match prefs.skill_mode {
                SkillMode::Off => false,
                SkillMode::Auto if !name.starts_with("global/") => true,
                _ => prefs.skills.contains(name),
            })
    }
}

/// Checks operate only on the text in a worker's private copy.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct OutputCheck {
    pub path: String,
    pub heading: bool,
    pub min_han: usize,
    pub max_han: usize,
    /// A stricter handoff minimum can leave room for a downstream editor.
    /// Only min_han and max_han are enforced again on the merged result.
    #[serde(skip_serializing_if = "is_zero")]
    pub draft_min_han: usize,
    pub max_revisions: usize,
    pub review_revisions: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

impl OutputCheck {
    fn validate(&self) -> Result<(), &'static str> {
        if self.path.trim().is_empty()
            || self.path.len() > 512
            || self.path.contains(['\0', '\\'])
            || self
                .path
                .split('/')
                .any(|p| p.is_empty() || p.starts_with('.'))
            || self.max_revisions > 2
            || self.review_revisions > 2
            || self.min_han.max(self.draft_min_han) > 65536
            || self.max_han > 65536
            || (self.draft_min_han > 0 && self.draft_min_han < self.min_han)
            || (self.max_han > 0 && self.min_han.max(self.draft_min_han) > self.max_han)
        {
            return Err("请使用工作目录内的普通文件、有效字数范围和最多两次返工");
        }
        Ok(())
    }

    pub fn for_handoff(&self) -> Self {
        Self {
            min_han: self.min_han.max(self.draft_min_han),
            draft_min_han: 0,
            ..self.clone()
        }
    }

    pub fn evaluate(&self, text: &str) -> Result<String, String> {
        if text.trim().is_empty() {
            return Err(format!("{} 不能为空", self.path));
        }
        let body = if self.heading {
            let (title, body) = text.split_once('\n').unwrap_or((text, ""));
            if !title
                .trim_start_matches('\u{feff}')
                .strip_prefix("# ")
                .is_some_and(|s| !s.trim().is_empty())
                || body.trim().is_empty()
            {
                return Err(format!("{} 需要以一级标题开头，下一行开始正文", self.path));
            }
            body
        } else {
            text
        };
        let count = body.chars().filter(|c| matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{2a6df}')).count();
        let report = format!("文件 {} · 正文 {count} 个汉字", self.path);
        if count < self.min_han || (self.max_han > 0 && count > self.max_han) {
            let gap = if count < self.min_han {
                format!("还差 {} 个汉字", self.min_han - count)
            } else {
                format!("超出 {} 个汉字", count - self.max_han)
            };
            let target = match (self.min_han, self.max_han) {
                (min, 0) => format!("至少 {min} 字"),
                (0, max) => format!("最多 {max} 字"),
                (min, max) if min == max => format!("{min} 字"),
                (min, max) => format!("{min}–{max} 字"),
            };
            // Give the worker an edit size, not just the hard boundary. Small
            // edits close to that boundary often miss it after punctuation is
            // excluded or the next editor trims a sentence.
            let suggestion = if self.max_han > self.min_han && self.min_han > 0 {
                let middle = self.min_han + (self.max_han - self.min_han) / 2;
                if count < self.min_han {
                    format!(
                        "。建议一次净增加约 {} 个汉字，目标 {middle} 字",
                        middle - count
                    )
                } else {
                    format!(
                        "。建议一次净删减约 {} 个汉字，目标 {middle} 字",
                        count - middle
                    )
                }
            } else {
                String::new()
            };
            return Err(format!("{report}，{gap}，要求{target}{suggestion}"));
        }
        Ok(report)
    }

    /// Give short, unique snippets suitable for edit_file without reprinting
    /// the entire chapter into every tool result.
    pub fn anchors(&self, text: &str) -> Vec<String> {
        let lines: Vec<_> = text
            .lines()
            .skip(usize::from(self.heading))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let mut out = Vec::new();
        for group in lines.chunks(lines.len().div_ceil(4).max(1)) {
            let snippet = group.iter().rev().take(8).find_map(|line| {
                let start = line.char_indices().rev().nth(39).map_or(0, |(pos, _)| pos);
                let tail = &line[start..];
                (text.match_indices(tail).take(2).count() == 1).then(|| tail.to_owned())
            });
            if let Some(snippet) = snippet {
                out.push(snippet);
            }
        }
        out
    }
}

#[cfg(test)]
mod output_tests {
    use super::OutputCheck;

    #[test]
    fn draft_margin_is_only_required_before_editing() {
        let mut check = OutputCheck {
            path: "draft.md".into(),
            min_han: 3000,
            draft_min_han: 3150,
            max_han: 3500,
            ..Default::default()
        };
        assert!(check.validate().is_ok());
        assert!(check.for_handoff().evaluate(&"字".repeat(3150)).is_ok());
        assert!(check.for_handoff().evaluate(&"字".repeat(3100)).is_err());
        assert!(check.evaluate(&"字".repeat(3100)).is_ok());
        assert!(check.evaluate(&"字".repeat(2999)).is_err());
        assert!(check.evaluate(&"字".repeat(3501)).is_err());
        check.draft_min_han = 3501;
        assert!(check.validate().is_err());
        check.draft_min_han = 2999;
        assert!(check.validate().is_err());
    }

    #[test]
    fn counted_body_ignores_heading_and_suggests_an_edit_within_bounds() {
        let mut check = OutputCheck {
            path: "draft.md".into(),
            heading: true,
            min_han: 4,
            max_han: 8,
            ..Default::default()
        };
        let chapter = "# 标题\n甲乙。42 xyz\n";
        let short = check.evaluate(chapter).unwrap_err();
        assert!(short.contains("还差 2 个汉字") && short.contains("净增加约 4 个汉字"));
        for count in 4..=8 {
            assert!(
                check
                    .evaluate(&format!("# 标题\n{}", "字".repeat(count)))
                    .is_ok()
            );
        }
        let long = check.evaluate("# 标题\n一二三四五六七八九").unwrap_err();
        assert!(long.contains("超出 1 个汉字") && long.contains("净删减约 3 个汉字"));
        check.max_han = 0;
        assert!(!check.evaluate(chapter).unwrap_err().contains("建议"));
        check.max_han = 4;
        assert!(!check.evaluate(chapter).unwrap_err().contains("建议"));
        assert!(check.evaluate("正文没有标题").is_err());
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<Temporary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<OutputCheck>,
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
    pub fn fixed(id: i64, task: String) -> Self {
        Self {
            agent_id: Some(id),
            task,
            temporary: None,
            check: None,
            read_only: false,
            parallel: false,
            depends_on: None,
            workspace_id: None,
        }
    }

    pub fn validate(&self, prefs: &Preferences) -> Result<(), &'static str> {
        self.validate_form(false)?;
        if self.agent_id.is_some_and(|id| !prefs.permits(id)) {
            return Err("未授权指定的固定助手");
        }
        if let Some(role) = &self.temporary {
            if !prefs.allow_temporary {
                return Err("核心助手未开启临时助手");
            }
            if !role.model.is_empty() && !prefs.temporary_models.contains(&role.model) {
                return Err("临时助手模型不在授权清单中，留空可跟随本轮模型");
            }
        }
        Ok(())
    }

    pub(super) fn validate_form(&self, named: bool) -> Result<(), &'static str> {
        if self.task.trim().is_empty() || self.task.chars().count() > 2000 {
            return Err("每项任务须填写 1–2000 字的说明");
        }
        if let Some(check) = &self.check {
            if self.read_only {
                return Err("正文检查只能配置在写作步骤上");
            }
            check.validate()?;
            if check.review_revisions > 0
                && self
                    .temporary
                    .as_ref()
                    .is_none_or(|role| role.commands || role.mcp || role.ask_user)
            {
                return Err("审查后自动返工只适用于未申请命令、MCP 或提问的临时编辑");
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

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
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
    pub allow_temporary: bool,
    pub temporary_models: BTreeSet<String>,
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

fn valid_skill(s: &str) -> bool {
    let name = s.strip_prefix("global/").unwrap_or(s);
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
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
        if self.skills.len() > 128 || !self.skills.iter().all(|s| valid_skill(s)) {
            return Err("技能名称需与目录一致，全局技能使用 global/名称");
        }
        if self.temporary_models.len() > 32
            || self
                .temporary_models
                .iter()
                .any(|m| m.trim().is_empty() || m.starts_with("cli/"))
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
            stage.validate(self)?;
        }
        Ok(())
    }
}
