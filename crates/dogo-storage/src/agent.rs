//! 助手及授权的持久化结构。验证和模型提示词的构造保留在执行层。
pub use dogo_memory::MEMORY_LIMIT;
pub use dogo_skills::{SkillMode, Stage, Workflow};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 首次创建的助手接收原有会话，也供未指定助手的客户端使用。
pub const DEFAULT_AGENT_ID: i64 = 1;

#[derive(Serialize)]
pub struct AgentSummary {
    pub id: i64,
    pub name: String,
    pub model: String,
    pub role: String,
    pub has_workflow: bool,
}

/// 一轮对话开始时从数据库读取，供这一轮的每次模型请求使用。
#[derive(Deserialize, Serialize)]
pub struct AgentSettings {
    pub name: String,
    pub model: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub memory: String,
    #[serde(default)]
    pub preferences: Preferences,
    #[serde(default, skip_serializing)]
    pub tools: Option<ToolPolicy>,
}

#[derive(Serialize)]
pub struct Agent {
    pub id: i64,
    pub revision: i64,
    #[serde(flatten)]
    pub settings: AgentSettings,
}

/// 助手持久化的能力上限。工作区、临时角色与执行阶段只能收窄这些权限。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolPolicy {
    pub revision: i64,
    pub memory_update: bool,
    pub read_file: bool,
    pub write_file: bool,
    #[serde(default)]
    pub delegate_task: bool,
    pub run_command: bool,
    #[serde(default)]
    pub auto_directory_queries: bool,
    #[serde(default)]
    pub computer_use: bool,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMode {
    #[default]
    Same,
    Dialogue,
    Current,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub role: String,
    pub effort: String,
    // 只接收旧配置，避免严格解码拒绝已有助手。
    #[serde(rename = "quick", skip_serializing)]
    pub _legacy_quick: bool,
    pub history_turns: usize,
    pub summarize: bool,
    pub project_notes: bool,
    pub personal_notes: bool,
    pub history_mode: HistoryMode,
    pub context_kib: usize,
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
    pub share_dialogue: bool,
}
