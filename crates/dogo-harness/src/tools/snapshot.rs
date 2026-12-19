//! 固定本次推理的权限上限与真实执行绑定。
use super::{DELEGATE_TASK, TurnTools, function_definition, parse, router::ToolRouter, skills};
use crate::agent::Policy;
use crate::agent::{AgentSummary, Preferences, SkillMode, ToolPolicy};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use tokio::task::block_in_place;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolScope {
    WithDelegation,
    Standard,
    Review,
    Summary,
}

pub(crate) struct ToolSnapshot {
    pub(super) scope: ToolScope,
    pub(super) notes: dogo_memory::Notes<dogo_storage::DocumentRoot>,
    pub(crate) personal_notes: bool,
    pub(crate) project_notes: bool,
    pub(crate) collaboration: bool,
    pub(crate) skills: BTreeMap<String, skills::Available>,
    pub(crate) allow_temporary: bool,
    pub(super) memory_update: bool,
    pub(super) read_root: Option<String>,
    pub(super) write_root: Option<String>,
    pub(super) command_root: Option<String>,
    pub(super) background: bool,
    pub(super) auto_directory_queries: bool,
    pub(crate) delegate_targets: Vec<AgentSummary>,
    pub(super) router: ToolRouter,
}

impl ToolSnapshot {
    pub(crate) fn has_mcp_tools(&self) -> bool {
        self.router.has_mcp()
    }

    pub(crate) fn can_run_command(&self) -> bool {
        self.command_root.is_some()
    }
    pub(crate) fn can_write(&self) -> bool {
        self.write_root.is_some() && self.read_root.is_some()
    }
    pub(crate) fn source(&self) -> Option<&str> {
        self.read_root.as_deref()
    }
    pub(crate) fn permits_agent(&self, id: i64) -> bool {
        self.delegate_targets.iter().any(|a| a.id == id)
    }
    // 已在执行的流程无需再次发现和加载。审查时仍保留已授权的能力与角色技能。
    pub(super) fn loadable_skills(&self) -> impl Iterator<Item = (&String, &skills::Available)> {
        self.skills.iter().filter(|(_, skill)| {
            (self.scope != ToolScope::Review || skill.workflow.is_none())
                && (self.collaboration || skill.workflow.is_none())
        })
    }

    pub(crate) fn restrict_to(&mut self, definitions: &[Value]) {
        self.router.restrict_to(definitions);
    }

    pub(crate) fn definitions(&self) -> Vec<Value> {
        let mut definitions = self.router.definitions(self);
        if !self.delegate_targets.is_empty() {
            let names: Vec<_> = self
                .delegate_targets
                .iter()
                .map(|agent| {
                    if agent.role.is_empty() {
                        format!("{}={}", agent.id, agent.name)
                    } else {
                        format!("{}={}（{}）", agent.id, agent.name, agent.role)
                    }
                })
                .collect();
            let ids: Vec<_> = self.delegate_targets.iter().map(|agent| agent.id).collect();
            definitions.push(function_definition(DELEGATE_TASK,
                &format!("将一项独立任务交给另一助手，接收它的最终答复。子助手仅收到 task，使用父子共同授权的内置工具。同一批连续发起多个委派将使用独立副本并行执行并合并，存在依赖时请等前序结果再委派。可选助手：{}", names.join("、")),
                json!({
                    "type": "object",
                    "properties": { "agent_id": {"type":"integer","enum":ids}, "task":{"type":"string"} },
                    "required": ["agent_id","task"], "additionalProperties": false
                })));
        }
        definitions
    }

    pub(crate) fn delegation(&self, arguments: &str) -> Result<Delegation, String> {
        if self.delegate_targets.is_empty() {
            return Err("本次请求没有可用的已授权工具 delegate_task".into());
        }
        let task: Delegation = parse(arguments)?;
        if !self
            .delegate_targets
            .iter()
            .any(|agent| agent.id == task.agent_id)
        {
            return Err("只能委派给本次工具清单中的其他助手".into());
        }
        if task.task.trim().is_empty() {
            return Err("委派任务不能为空".into());
        }
        Ok(task)
    }

    pub(crate) fn skill_instructions(
        &self,
        base: &str,
        input: &str,
        prefs: &Preferences,
    ) -> String {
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
            if !self.collaboration && skill.workflow.is_some() {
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
pub(crate) struct Delegation {
    pub(crate) agent_id: i64,
    pub(crate) task: String,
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
    pub(crate) async fn snapshot(
        &self,
        scope: ToolScope,
    ) -> Result<ToolSnapshot, Box<dyn std::error::Error + Send + Sync>> {
        let read_only = matches!(scope, ToolScope::Review | ToolScope::Summary);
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
        let read_only = matches!(scope, ToolScope::Review | ToolScope::Summary);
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
        if !self.features.collaboration {
            policy.delegate_task = false;
        }
        if !self.features.memory {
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
        let personal_notes = self.features.memory
            && self.temporary.is_none()
            && self.preferences.personal_notes
            && current.personal_notes
            && self.store.document_root().is_some();
        // 项目笔记还可来自 SQLite。它不依赖全局 Markdown 目录是否启用。
        let project_notes = self.features.memory
            && self.project.is_some()
            && self.preferences.project_notes
            && current.project_notes
            && policy.read_file
            && root.is_some();
        let notes = dogo_memory::Notes::index(
            self.store
                .document_root()
                .filter(|_| self.temporary.is_none()),
            self.agent_id,
            personal_notes,
            self.project.filter(|_| project_notes),
        );
        let mut snapshot = ToolSnapshot {
            scope,
            personal_notes,
            project_notes,
            collaboration: self.features.collaboration,
            notes,
            skills,
            allow_temporary: scope == ToolScope::WithDelegation
                && policy.delegate_task
                && self.parent.is_none()
                && self.preferences.allow_temporary
                && current.allow_temporary,
            memory_update: self.features.memory && policy.memory_update,
            read_root: root.filter(|_| policy.read_file).cloned(),
            write_root: root
                .filter(|_| policy.write_file && (self.isolated.is_none() || policy.read_file))
                .cloned(),
            background: self.features.terminal
                && self.isolated.is_none()
                && self.parent.is_none()
                && root.is_some()
                && policy.run_command
                && self.approvals.is_some(),
            command_root: root
                .filter(|_| policy.run_command && self.approvals.is_some())
                .cloned(),
            auto_directory_queries: policy.auto_directory_queries,
            delegate_targets,
            router: ToolRouter::default(),
        };
        snapshot.router = ToolRouter::build(&snapshot, mcp)?;
        Ok(snapshot)
    }
}
