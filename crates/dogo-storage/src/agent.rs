//! DogO 执行身份及授权的持久化结构。验证和模型提示词的构造保留在执行层。
pub use dogo_memory::MEMORY_LIMIT;
pub use dogo_skills::SkillMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 新数据目录的唯一执行身份。
pub const DEFAULT_AGENT_ID: i64 = 1;

/// 一轮对话开始时从数据库读取，供这一轮的每次模型请求使用。
#[derive(Deserialize, Serialize)]
pub struct AgentSettings {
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

/// 工具开关是持久化的能力上限，运行阶段只能收窄。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolPolicy {
    pub revision: i64,
    pub memory_update: bool,
    pub read_file: bool,
    pub write_file: bool,
    pub run_command: bool,
    #[serde(default)]
    pub auto_directory_queries: bool,
    #[serde(default)]
    pub computer_use: bool,
    /// 只有本机已安装独立搜索配置时才生效。None 沿用该配置，false 明确禁用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_search: Option<bool>,
    /// 接受客户端回传的只读能力标记，不能用它创建连接或授权。
    #[serde(default, skip_serializing)]
    pub web_search_configured: Option<bool>,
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
    pub effort: String,
    pub history_mode: HistoryMode,
    pub skill_mode: SkillMode,
    pub skills: BTreeSet<String>,
}
