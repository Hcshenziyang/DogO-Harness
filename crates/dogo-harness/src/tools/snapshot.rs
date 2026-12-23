//! 固定本次推理的权限上限与真实执行绑定。
use super::{TurnTools, router::ToolRouter, skills};
use crate::agent::AgentSummary;
use crate::agent::Policy;
use crate::agent::{Preferences, SkillMode, ToolPolicy};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use tokio::task::block_in_place;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolScope {
    WithDelegation,
    Standard,
    Review,
    Summary,
}

pub struct ToolSnapshot {
    pub(super) scope: ToolScope,
    #[cfg(feature = "memory")]
    pub(super) notes: AuthorizedNotes,
    pub(crate) workflow_enabled: bool,
    // 规划可继续使用成员名单，但不能直接执行被阶段策略隐藏的委派工具。
    direct_delegation: bool,
    pub(crate) skills: BTreeMap<String, skills::Available>,
    pub(crate) allow_temporary: bool,
    pub(super) memory_update: bool,
    pub(super) read_root: Option<String>,
    pub(super) write_root: Option<String>,
    pub(super) command_root: Option<String>,
    pub(super) background: bool,
    pub(super) workspace_trust: bool,
    pub(super) auto_directory_queries: bool,
    pub(crate) delegate_targets: Vec<AgentSummary>,
    pub(super) router: ToolRouter,
    pub(crate) images: Option<(i64, BTreeMap<usize, String>)>,
}

impl ToolSnapshot {
    pub fn targets(&self) -> &[AgentSummary] {
        &self.delegate_targets
    }
    pub fn allows_temporary(&self) -> bool {
        self.allow_temporary
    }
    pub fn skills(&self) -> &BTreeMap<String, skills::Available> {
        &self.skills
    }

    pub fn has_mcp_tools(&self) -> bool {
        self.router.has_mcp()
    }

    pub fn can_run_command(&self) -> bool {
        self.command_root.is_some()
    }
    pub fn can_write(&self) -> bool {
        self.write_root.is_some() && self.read_root.is_some()
    }
    pub fn source(&self) -> Option<&str> {
        self.read_root.as_deref()
    }
    pub fn permits_agent(&self, id: i64) -> bool {
        self.delegate_targets.iter().any(|a| a.id == id)
    }
    // 已在执行的流程无需再次发现和加载。审查时仍保留已授权的能力与角色技能。
    pub(super) fn loadable_skills(&self) -> impl Iterator<Item = (&String, &skills::Available)> {
        self.skills.iter().filter(|(_, skill)| {
            (self.scope != ToolScope::Review || skill.workflow.is_none())
                && (self.workflow_enabled || skill.workflow.is_none())
        })
    }

    pub(crate) fn add_image_tool(&mut self, tool: &'static super::ImageTool) -> Result<(), String> {
        self.router.register(super::router::Binding::Image(tool))
    }

    pub(crate) fn restrict_to(&mut self, definitions: &[Value]) {
        self.router.restrict_to(definitions);
        self.direct_delegation &= definitions
            .iter()
            .any(|d| d["name"] == super::DELEGATE_TASK);
    }

    pub(crate) fn definitions(&self) -> Vec<Value> {
        let mut definitions = self.router.definitions(self);
        self.add_delegation(&mut definitions);
        definitions
    }

    fn add_delegation(&self, definitions: &mut Vec<Value>) {
        if self.direct_delegation {
            let names: Vec<_> = self
                .targets()
                .iter()
                .map(|agent| {
                    if agent.role.is_empty() {
                        format!("{}={}", agent.id, agent.name)
                    } else {
                        format!("{}={}（{}）", agent.id, agent.name, agent.role)
                    }
                })
                .collect();
            let ids: Vec<_> = self.targets().iter().map(|agent| agent.id).collect();
            definitions.push(super::function_definition(super::DELEGATE_TASK,
                &format!("将一项独立任务交给另一助手，接收它的最终答复。子助手仅收到 task，使用父子共同授权的内置工具。可选助手：{}", names.join("、")),
                serde_json::json!({
                    "type": "object",
                    "properties": { "agent_id": {"type":"integer","enum":ids}, "task":{"type":"string"} },
                    "required": ["agent_id","task"], "additionalProperties": false
                })));
        }
    }

    pub fn delegation(&self, arguments: &str) -> Result<Delegation, String> {
        if !self.direct_delegation {
            return Err("本次请求没有可用的已授权工具 delegate_task".into());
        }
        let task: Delegation = super::parse(arguments)?;
        if !self.permits_agent(task.agent_id) {
            return Err("只能委派给本次工具清单中的其他助手".into());
        }
        if task.task.trim().is_empty() {
            return Err("委派任务不能为空".into());
        }
        Ok(task)
    }

    /// 只有输入开头可见的流程型 Skill 触发编排，正文里的引用和普通 Skill 不触发。
    pub(crate) fn invokes_workflow(&self, input: &str) -> bool {
        self.workflow_names(input).next().is_some()
    }

    pub fn workflow_names<'a>(&'a self, input: &'a str) -> impl Iterator<Item = &'a str> {
        input
            .split_whitespace()
            .take_while(|word| word.starts_with('$'))
            .filter_map(|word| Self::mentions(word).next())
            .filter(|name| self.skills.get(*name).is_some_and(|s| s.workflow.is_some()))
    }

    pub fn skill_instructions(&self, base: &str, input: &str, prefs: &Preferences) -> String {
        if self.skills.is_empty() {
            return base.into();
        }
        let mut instructions = format!("{base}\n\n");
        let mut requested = Self::mentions(input)
            .filter(|s| self.skills.contains_key(*s))
            .collect::<Vec<_>>();
        if prefs.skill_mode == SkillMode::Pinned {
            requested.extend(prefs.skills.iter().map(String::as_str));
        }
        let mut remaining = 16_384usize;
        if self.scope != ToolScope::Summary && self.loadable_skills().next().is_some() {
            instructions.push_str(
                "当前助手可用技能。根据任务匹配描述，通过 load_skill 读取适用的技能说明再执行。\n",
            );
            for (name, skill) in self.loadable_skills() {
                let description = &skill.description;
                instructions.push_str(&format!("- {name}: {description}\n"));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for name in requested {
            if !seen.insert(name) {
                continue;
            }
            let Some(skill) = self.skills.get(name) else {
                continue;
            };
            if !self.workflow_enabled && skill.workflow.is_some() {
                continue;
            }
            if let Ok(body) = &skill.body
                && body.len() <= remaining
            {
                remaining -= body.len();
                instructions.push_str(&format!("用户引用的技能 {name}：\n{body}\n"));
            } else if !matches!(self.scope, ToolScope::Review | ToolScope::Summary) {
                instructions.push_str(&format!(
                    "技能 {name} 尚未附上正文，执行前请调用 load_skill 读取。\n"
                ));
            }
        }
        instructions
    }

    pub(crate) fn mentions(input: &str) -> impl Iterator<Item = &str> {
        input
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | '-' | '/')))
            .filter_map(|s| s.strip_prefix('$'))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delegation {
    pub agent_id: i64,
    pub task: String,
}

/// 在 MCP 服务表的同一次读取中捕获绑定与授权。扫描磁盘前必须归还读锁，
/// 避免离线的项目目录阻塞撤权、断开连接或关闭服务。
struct Grants {
    policy: ToolPolicy,
    current: Preferences,
    delegate_targets: Vec<AgentSummary>,
    mcp: Vec<Arc<dogo_mcp::McpTool>>,
}

impl TurnTools {
    pub async fn snapshot(
        &self,
        scope: ToolScope,
    ) -> Result<ToolSnapshot, Box<dyn std::error::Error + Send + Sync>> {
        let read_only = self.permission_mode() == Some(super::PermissionMode::ReadOnly)
            || matches!(scope, ToolScope::Review | ToolScope::Summary);
        if !read_only && block_in_place(|| self.mcp_allowed())? {
            self.mcp.recover().await;
        }
        let grants = self
            .mcp
            .with_authorized_tools(|mcp| block_in_place(|| self.capture_grants(scope, mcp)))
            .await?;
        Ok(block_in_place(|| self.load_snapshot(scope, grants))?)
    }

    fn capture_grants(
        &self,
        scope: ToolScope,
        mut mcp: Vec<Arc<dogo_mcp::McpTool>>,
    ) -> rusqlite::Result<Grants> {
        let mut policy = self.effective_policy()?;
        let current = self.store.agent_preferences(self.agent_id)?;
        let read_only = self.permission_mode() == Some(super::PermissionMode::ReadOnly)
            || matches!(scope, ToolScope::Review | ToolScope::Summary);
        if read_only || (self.isolated.is_some() && self.parent.is_none()) {
            policy.write_file = false;
            policy.delegate_task = false;
            policy.memory_update = false;
        }
        if read_only {
            policy.run_command = false;
            policy.auto_directory_queries = false;
        }
        if read_only || !self.mcp_allowed()? {
            mcp.clear();
        }
        if !self.capabilities.memory {
            policy.memory_update = false;
        }
        let delegate_targets = if scope == ToolScope::WithDelegation && policy.delegate_task {
            self.store
                .agents()?
                .into_iter()
                .filter(|agent| {
                    agent.id != self.agent_id
                        && self.preferences.permits_target(agent.id, &agent.model)
                        && current.permits_target(agent.id, &agent.model)
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Grants {
            policy,
            current,
            delegate_targets,
            mcp,
        })
    }

    fn load_snapshot(&self, scope: ToolScope, grants: Grants) -> Result<ToolSnapshot, String> {
        let Grants {
            policy,
            current,
            delegate_targets,
            mcp,
        } = grants;
        // 助手决定工具权限，当前任务绑定工作目录。协作副本优先于原目录。
        let root = self
            .isolated
            .as_ref()
            .or_else(|| self.workspace.as_ref().map(|w| &w.root))
            .filter(|_| self.attached().unwrap_or(false));
        let mut skills = if policy.read_file {
            skills::discover(
                root.map(String::as_str),
                self.global_skills.as_ref(),
                &self.preferences,
            )
        } else {
            BTreeMap::new()
        };
        skills.retain(|name, skill| skill.permitted_by(name, |id| current.permits_skill(id)));
        let mut snapshot = ToolSnapshot {
            scope,
            workflow_enabled: self.capabilities.workflow
                && self.permission_mode() != Some(super::PermissionMode::ReadOnly),
            #[cfg(feature = "memory")]
            notes: self.authorized_notes(&current, policy.read_file && root.is_some()),
            skills,
            allow_temporary: self.capabilities.workflow
                && scope == ToolScope::WithDelegation
                && policy.delegate_task
                && self.parent.is_none()
                && self.preferences.allow_temporary
                && current.allow_temporary,
            memory_update: cfg!(feature = "memory")
                && self.capabilities.memory
                && policy.memory_update,
            read_root: root.filter(|_| policy.read_file).cloned(),
            write_root: root
                .filter(|_| policy.write_file && (self.isolated.is_none() || policy.read_file))
                .cloned(),
            background: self.capabilities.background
                && self.isolated.is_none()
                && self.parent.is_none()
                && root.is_some()
                && policy.run_command
                && self.approvals.is_some(),
            command_root: root
                .filter(|_| policy.run_command && self.approvals.is_some())
                .cloned(),
            workspace_trust: self.permission_mode() == Some(super::PermissionMode::Workspace),
            auto_directory_queries: policy.auto_directory_queries,
            direct_delegation: !delegate_targets.is_empty(),
            delegate_targets,
            images: None,
            router: ToolRouter::default(),
        };
        snapshot.router = ToolRouter::build(&snapshot, mcp)?;
        Ok(snapshot)
    }
}

/// 把授权范围与本次可见的文件名绑定。后续组装只能使用这里选中的项目。
#[cfg(feature = "memory")]
pub(super) struct AuthorizedNotes {
    pub personal: bool,
    pub project: Option<i64>,
    pub files: dogo_memory::Notes<dogo_storage::DocumentRoot>,
}

#[cfg(feature = "memory")]
impl TurnTools {
    fn authorized_notes(&self, current: &Preferences, readable_workspace: bool) -> AuthorizedNotes {
        let root = self
            .store
            .document_root()
            .filter(|_| self.capabilities.memory && self.temporary.is_none());
        let personal = root.is_some() && self.preferences.personal_notes && current.personal_notes;
        // 项目入口也可来自 SQLite，不要求挂载 Markdown 目录。
        let project = self.project.filter(|_| {
            self.capabilities.memory
                && self.preferences.project_notes
                && current.project_notes
                && readable_workspace
        });
        AuthorizedNotes {
            personal,
            project,
            files: dogo_memory::Notes::index(root, self.agent_id, personal, project),
        }
    }
}
