//! 固定本次推理的权限上限与真实执行绑定。
use super::{
    PermissionMode, TurnTools,
    router::{Binding, ToolRouter},
    skills,
};
use crate::agent::{Policy, Preferences, ToolPolicy};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::task::block_in_place;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolScope {
    Standard,
    Review,
    Summary,
}

pub struct ToolSnapshot {
    pub(super) scope: ToolScope,
    pub(super) mode: Option<PermissionMode>,
    pub(super) policy_revision: i64,
    attached: bool,
    /// Git 查询固定在获准的真实工作树上。后续隔离文件读写根不会改变此身份。
    pub(super) git_workspace: Option<crate::workspace::Workspace>,
    pub(crate) skills: BTreeMap<String, skills::Available>,
    pub(crate) skill_descriptions: BTreeMap<String, String>,
    pub(super) read_root: Option<String>,
    pub(super) write_root: Option<String>,
    pub(super) command_root: Option<String>,
    pub(super) command_target: Option<Arc<super::isolated::CommandTarget>>,
    pub(super) background: bool,
    pub(super) web_search: bool,
    pub(super) workspace_trust: bool,
    pub(super) auto_directory_queries: bool,
    pub(crate) computer_use: bool,
    pub(super) router: ToolRouter,
    pub(crate) images: Option<(i64, BTreeMap<usize, String>)>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct ToolInfo {
    source: crate::config::ToolSource,
    purpose: String,
    read_only: bool,
    main_only: bool,
}

impl ToolInfo {
    fn new(name: &str, binding: &Binding) -> Self {
        Self {
            source: binding.source(),
            purpose: binding.purpose(),
            read_only: binding.effect().is_read()
                || matches!(binding, Binding::Mcp(tool) if tool.read_only()),
            main_only: matches!(binding, Binding::Window(_))
                || matches!(name, "start_service" | "service_output" | "stop_service"),
        }
    }
}

/// 可供在线选择的纯元数据。不含技能正文、参数定义、目录路径或可执行绑定。
pub(crate) struct Catalog {
    mode: Option<PermissionMode>,
    policy_revision: i64,
    attached: bool,
    pub tools: BTreeMap<String, ToolInfo>,
    pub skills: BTreeMap<String, String>,
    pub dependencies: BTreeMap<String, BTreeSet<String>>,
}

impl ToolSnapshot {
    pub(crate) fn permission_mode(&self) -> Option<PermissionMode> {
        self.mode
    }

    fn catalog(&self) -> Catalog {
        Catalog {
            mode: self.mode,
            policy_revision: self.policy_revision,
            attached: self.attached,
            tools: self
                .router
                .iter()
                .filter(|(_, binding)| !matches!(binding, Binding::Mcp(_)))
                .map(|(name, binding)| (name.to_owned(), ToolInfo::new(name, binding)))
                .collect(),
            skills: self.skill_descriptions.clone(),
            dependencies: self
                .skills
                .iter()
                .filter(|(_, skill)| skill.body.is_ok())
                .map(|(name, skill)| (name.clone(), skill.dependencies.clone()))
                .collect(),
        }
    }

    /// 在生成工具参数、技能提示、显式 $ 引用三条路径之前，先裁剪同一份真实路由。
    pub(crate) fn select_groups(
        &mut self,
        tools: Option<&BTreeSet<String>>,
        skills: Option<&BTreeSet<String>>,
    ) {
        if tools.is_none() && skills.is_none() {
            return;
        }
        let allows_tool = |name: &str| tools.is_none_or(|set| set.contains(name));
        if self.command_target.is_some() && !allows_tool("read_file") {
            self.router.retain(|name| name != super::RUN_COMMAND);
            self.command_root = None;
        }
        self.skills.retain(|name, skill| {
            allows_tool("load_skill")
                && skill.body.is_ok()
                && skill.permitted_by(name, |id| skills.is_none_or(|set| set.contains(id)))
        });
        self.skill_descriptions
            .retain(|name, _| self.skills.contains_key(name));
        self.router
            .retain(|name| allows_tool(name) && (name != "load_skill" || !self.skills.is_empty()));
        self.computer_use &= self
            .router
            .iter()
            .any(|(_, b)| matches!(b, Binding::Window(_)));
    }

    pub(crate) fn add_window_tools(&mut self, driver: bool) -> Result<(), String> {
        if !self.computer_use {
            return Ok(());
        }
        for &name in if driver {
            super::computer::DRIVER
        } else {
            super::computer::NAMES
        } {
            self.router.register(super::router::Binding::Window(name))?;
        }
        Ok(())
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
    pub(super) fn loadable_skills(&self) -> impl Iterator<Item = (&String, &skills::Available)> {
        self.skills.iter()
    }

    pub(crate) fn add_image_tool(&mut self, tool: &'static super::ImageTool) -> Result<(), String> {
        self.router.register(super::router::Binding::Image(tool))
    }

    pub(crate) fn restrict_to(&mut self, definitions: &[Value]) {
        self.router.restrict_to(definitions);
    }

    pub(crate) fn exposes(&self, name: &str) -> bool {
        self.router.get(name).is_some()
    }

    /// 执行前只判断本批是否可能改动状态。后续以实际回执为准。
    pub(crate) fn may_change(&self, call: &dogo_agent::ToolCall) -> bool {
        match self.router.get(&call.name) {
            None => false,
            // 验证命令的写入只存在于一次性副本，退出非零不表示文件工具发生了部分写入。
            Some(Binding::Builtin(tool))
                if self.command_target.is_some() && tool.name == super::RUN_COMMAND =>
            {
                false
            }
            Some(Binding::Window("computer_call")) => !serde_json::from_str(&call.arguments)
                .is_ok_and(|args| super::computer_history::is_read(&args)),
            Some(tool) => !tool.effect().is_read(),
        }
    }
    pub(crate) fn definitions(&self) -> Vec<Value> {
        self.router.definitions(self)
    }

    pub fn skill_instructions(&self, base: &str, input: &str) -> String {
        if self.skills.is_empty() {
            return base.into();
        }
        let mut instructions = format!("{base}\n\n");
        let requested = Self::mentions(input)
            .filter(|s| self.skills.contains_key(*s))
            .collect::<Vec<_>>();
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
/// 在 MCP 服务表的同一次读取中捕获绑定与授权。扫描磁盘前必须归还读锁，
/// 避免离线的项目目录阻塞撤权、断开连接或关闭服务。
struct Grants {
    mode: Option<PermissionMode>,
    policy: ToolPolicy,
    current: Preferences,
    mcp: Vec<Arc<dogo_mcp::McpTool>>,
}

impl TurnTools {
    /// 主线刚完成扫描时只留下一份元数据供紧接着的调度使用，永不复用其授权或执行快照。
    pub(crate) fn remember_catalog(&self, snapshot: &ToolSnapshot) {
        *self.catalog.lock().unwrap() = Some(snapshot.catalog());
    }

    pub(crate) async fn catalog(
        &self,
        image: Option<&'static super::ImageTool>,
    ) -> dogo_agent::Result<Catalog> {
        // 调度只查已连接服务，不触发 MCP 恢复或 tools/list。
        let mut grants = self
            .mcp
            .with_authorized_tools(|mcp| {
                block_in_place(|| self.capture_grants(self.permission_mode(), mcp))
            })
            .await?;
        block_in_place(|| {
            let previous = self.catalog.lock().unwrap().take();
            let remote = std::mem::take(&mut grants.mcp);
            let mut catalog = if let Some(mut cached) = previous
                && cached.mode == grants.mode
                && cached.policy_revision == grants.policy.revision
                && cached.attached == self.attached()?
            {
                cached
                    .skills
                    .retain(|name, _| grants.current.permits_skill(name));
                cached
                    .dependencies
                    .retain(|_, deps| deps.iter().all(|name| cached.skills.contains_key(name)));
                if cached.dependencies.is_empty() {
                    cached.tools.remove("load_skill");
                }
                cached
            } else {
                let mut snapshot = self.load_snapshot(ToolScope::Standard, grants)?;
                snapshot.add_window_tools(self.capabilities.computer_driver)?;
                if let Some(tool) = image {
                    snapshot.add_image_tool(tool)?;
                }
                snapshot.catalog()
            };
            for tool in remote {
                let name = tool.name().to_owned();
                let info = ToolInfo::new(&name, &Binding::Mcp(tool));
                if catalog.tools.insert(name, info).is_some() {
                    return Err("调度目录工具名称冲突".into());
                }
            }
            Ok(catalog)
        })
    }

    /// 目录只提供能力元数据。命令需要调度者显式分配后，才会绑定到具体的临时副本。
    pub(crate) fn independent_catalog(
        &self,
        restrict: impl FnOnce(&mut ToolSnapshot),
    ) -> dogo_agent::Result<Catalog> {
        tokio::task::block_in_place(|| {
            let grants = self.capture_grants(self.permission_mode(), Vec::new())?;
            let mut snapshot = self.load_snapshot(ToolScope::Standard, grants)?;
            restrict(&mut snapshot);
            let command = if snapshot.mode == Some(PermissionMode::Workspace)
                && snapshot.can_run_command()
                && snapshot.exposes("read_file")
                && self
                    .store
                    .execution_rules(self.agent_id)?
                    .execution
                    .is_empty()
            {
                snapshot
                    .router
                    .get(super::RUN_COMMAND)
                    .map(|binding| ToolInfo::new(super::RUN_COMMAND, binding))
            } else {
                None
            };
            snapshot.isolate("");
            let mut catalog = snapshot.catalog();
            if let Some(info) = command {
                catalog.tools.insert(super::RUN_COMMAND.to_owned(), info);
            }
            Ok(catalog)
        })
    }

    pub async fn snapshot(
        &self,
        scope: ToolScope,
    ) -> Result<ToolSnapshot, Box<dyn std::error::Error + Send + Sync>> {
        let mode = if scope == ToolScope::Standard {
            self.permission_mode()
        } else {
            Some(PermissionMode::ReadOnly)
        };
        if mode != Some(PermissionMode::ReadOnly) {
            self.mcp.recover().await;
        }
        let grants = self
            .mcp
            .with_authorized_tools(|mcp| block_in_place(|| self.capture_grants(mode, mcp)))
            .await?;
        Ok(block_in_place(|| self.load_snapshot(scope, grants))?)
    }

    fn capture_grants(
        &self,
        requested: Option<PermissionMode>,
        mut mcp: Vec<Arc<dogo_mcp::McpTool>>,
    ) -> rusqlite::Result<Grants> {
        let mode = self.permissions.for_snapshot(requested);
        let policy = self.policy_at(mode)?;
        let current = self.store.agent_preferences(self.agent_id)?;
        if mode == Some(PermissionMode::ReadOnly) {
            mcp.clear();
        }
        Ok(Grants {
            mode,
            policy,
            current,
            mcp,
        })
    }

    fn load_snapshot(&self, scope: ToolScope, grants: Grants) -> Result<ToolSnapshot, String> {
        let Grants {
            mode,
            policy,
            current,
            mcp,
        } = grants;
        let root = self
            .workspace
            .as_ref()
            .map(|w| &w.root)
            .filter(|_| self.attached().unwrap_or(false));
        let discovered = if policy.read_file {
            skills::discover(
                root.map(String::as_str),
                self.global_skills.as_ref(),
                &self.preferences,
                &current,
            )
        } else {
            skills::Discovery::default()
        };
        let mut snapshot = ToolSnapshot {
            mode,
            scope,
            policy_revision: policy.revision,
            web_search: self.web_search.is_some() && policy.web_search != Some(false),
            attached: root.is_some(),
            git_workspace: self
                .workspace
                .as_ref()
                .filter(|space| {
                    policy.read_file
                        && root.is_some()
                        && self.real_workspace()
                        && self.path_allowed_at(Some(space.id), ".")
                        && super::git::check_repo(&space.root).is_ok()
                })
                .cloned(),
            skills: discovered.skills,
            skill_descriptions: discovered.descriptions,
            read_root: root.filter(|_| policy.read_file).cloned(),
            write_root: root.filter(|_| policy.write_file).cloned(),
            background: self.capabilities.background
                && root.is_some()
                && policy.run_command
                && self.approvals.is_some(),
            command_root: root
                .filter(|_| policy.run_command && self.approvals.is_some())
                .cloned(),
            command_target: self
                .command_target()
                .filter(|_| {
                    mode == Some(PermissionMode::Workspace)
                        && root.is_some()
                        && self.approvals.is_some()
                        && policy.run_command
                        && policy.read_file
                        && self
                            .store
                            .execution_rules(self.agent_id)
                            .is_ok_and(|r| r.execution.is_empty())
                })
                .cloned(),
            workspace_trust: mode == Some(PermissionMode::Workspace),
            auto_directory_queries: policy.auto_directory_queries,
            computer_use: policy.computer_use && self.approvals.is_some(),
            images: None,
            router: ToolRouter::default(),
        };
        snapshot.router = ToolRouter::build(&snapshot, mcp)?;
        Ok(snapshot)
    }
}
