mod command;
mod files;
pub(crate) mod guest;
mod notes;
mod runtime;
pub(crate) mod skills;
mod terminal;
pub(crate) fn watched_text(root: &str, path: &str) -> std::io::Result<String> {
    files::read(root, path)
}
mod mcp;

use crate::{
    agent::{AgentSummary, MEMORY_LIMIT, Preferences, SkillMode, Temporary},
    store::SqliteStore,
};
pub(crate) use command::CommandGate;
#[cfg(unix)]
pub(crate) use command::ProcessGroup;
pub(crate) use files::{
    Delta, Proposal, RunCancellation, WorkspaceBatch, apply_workspaces, commit_copy,
    document_changes, normalize_root,
};
use futures_util::future::join_all;
pub(crate) use mcp::{Binding, Catalog, McpClient, McpError, ServerConfig};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::task::block_in_place;

pub(crate) const DELEGATE_TASK: &str = "delegate_task";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ToolPolicy {
    pub revision: i64,
    pub memory_update: bool,
    pub read_file: bool,
    pub write_file: bool,
    #[serde(default)]
    pub delegate_task: bool,
    pub run_command: bool,
    #[serde(default)]
    pub auto_directory_queries: bool,
}

pub(crate) struct AgentToolRegistry {
    pub(crate) sessions: Arc<terminal::Sessions>,
    store: SqliteStore,
    agents: Mutex<BTreeMap<i64, Arc<McpClient>>>,
    limits: Mutex<BTreeMap<(i64, usize), Arc<tokio::sync::Semaphore>>>,
}

impl AgentToolRegistry {
    pub(crate) fn new(store: SqliteStore) -> Self {
        Self {
            store,
            sessions: Default::default(),
            agents: Mutex::default(),
            limits: Default::default(),
        }
    }

    pub(crate) async fn permit(
        &self,
        agent: i64,
        limit: usize,
    ) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, tokio::sync::AcquireError> {
        if limit == 0 {
            return Ok(None);
        }
        let gate = self
            .limits
            .lock()
            .unwrap()
            .entry((agent, limit))
            .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(limit)))
            .clone();
        gate.acquire_owned().await.map(Some)
    }
    pub(crate) fn agent(&self, id: i64) -> rusqlite::Result<Arc<McpClient>> {
        use std::collections::btree_map::Entry;
        block_in_place(|| {
            let mut agents = self.agents.lock().unwrap();
            Ok(Arc::clone(match agents.entry(id) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(e) => e.insert(Arc::new(McpClient::load(id, self.store.clone())?)),
            }))
        })
    }

    pub(crate) fn turn(
        &self,
        agent: &crate::agent::Agent,
        workspace_root: Option<String>,
        commands: Option<Arc<CommandGate>>,
        cancel: Arc<RunCancellation>,
    ) -> rusqlite::Result<TurnTools> {
        Ok(TurnTools {
            sessions: self.sessions.clone(),
            mcp: self.agent(agent.id)?,
            agent_id: agent.id,
            model: agent.settings.model.clone(),
            parent: None,
            temporary: None,
            files: Default::default(),
            cancel,
            store: self.store.clone(),
            memory: Mutex::new(agent.settings.memory.clone()),
            isolated: None,
            workspace_root,
            workspace: None,
            project: None,
            preferences: Preferences::default(),
            commands,
        })
    }

    pub(crate) async fn shutdown(&self) {
        self.sessions.shutdown().await;
        let agents = std::mem::take(&mut *self.agents.lock().unwrap());
        for agent in agents.into_values() {
            agent.shutdown().await;
        }
    }
}

#[derive(Clone, Copy)]
struct DelegatedGrants {
    agent_id: i64,
    memory: bool,
    command: bool,
    read_only: bool,
    read: bool,
    write: bool,
}

pub(crate) struct TurnTools {
    sessions: Arc<terminal::Sessions>,
    cancel: Arc<RunCancellation>,
    parent: Option<DelegatedGrants>,
    pub(crate) temporary: Option<Temporary>,
    files: Arc<files::FileAccess>,
    agent_id: i64,
    model: String,
    store: SqliteStore,
    mcp: Arc<McpClient>,
    memory: Mutex<String>,
    pub(crate) workspace_root: Option<String>,
    isolated: Option<String>,
    pub(crate) workspace: Option<(i64, i64)>,
    pub(crate) project: Option<i64>,
    pub(crate) preferences: Preferences,
    pub(crate) commands: Option<Arc<CommandGate>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolScope {
    WithDelegation,
    Standard,
    Review,
    Summary,
}

pub(crate) struct ToolSnapshot {
    scope: ToolScope,
    notes: notes::Notes,
    pub(crate) skills: BTreeMap<String, skills::Available>,
    pub(crate) allow_temporary: bool,
    memory_update: bool,
    read_root: Option<String>,
    write_root: Option<String>,
    command_root: Option<String>,
    background: bool,
    auto_directory_queries: bool,
    pub(crate) delegate_targets: Vec<AgentSummary>,
    mcp: mcp::McpTools,
}

impl ToolSnapshot {
    pub(crate) fn has_mcp_tools(&self) -> bool {
        self.mcp.definitions().next().is_some()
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
    fn loadable_skills(&self) -> impl Iterator<Item = (&String, &skills::Available)> {
        self.skills
            .iter()
            .filter(|(_, skill)| self.scope != ToolScope::Review || skill.workflow.is_none())
    }

    pub(crate) fn definitions(&self) -> Value {
        if self.scope == ToolScope::Summary {
            return json!([]);
        }
        let mut definitions = Vec::new();
        for (enabled, name, description, fields) in [
            (
                self.memory_update,
                "memory_update",
                "用完整笔记更新本助手的私有记忆，最多 4000 字符，后续对话回合可见",
                &["memory"][..],
            ),
            (
                self.read_root.is_some() && self.write_root.is_some(),
                "move_file",
                "在工作区内移动或重命名已完整读取的文本文件，自动创建目录，不覆盖目标。",
                &["path", "destination"][..],
            ),
            (
                self.read_root.is_some() && self.write_root.is_some(),
                "delete_file",
                "删除已完整读取的文本文件。只操作明确要求删除的文件。",
                &["path"][..],
            ),
            (
                self.write_root.is_some(),
                "write_file",
                "创建 UTF-8 文本并自动创建缺少的目录，最多 64 KiB。替换已有文件前必须先完整 read_file，局部修改优先 edit_file。",
                &["path", "content"][..],
            ),
            (
                self.background,
                "start_service",
                "用户明确要求持续运行服务时申请启动后台终端。将在回合结束后继续运行，需单独审批。",
                &["command"][..],
            ),
            (
                self.background,
                "service_output",
                "获取本轮启动的服务状态与最近输出。",
                &["id"][..],
            ),
            (
                self.background,
                "stop_service",
                "停止本轮启动的后台服务及其子进程。",
                &["id"][..],
            ),
            (
                self.command_root.is_some(),
                "run_command",
                "在当前项目目录执行本地命令，按用户的工具权限审批，60 秒超时。用户拒绝后不要重试。",
                &["command"][..],
            ),
        ] {
            if enabled {
                let properties = fields
                    .iter()
                    .map(|field| (field.to_string(), json!({"type":"string"})))
                    .collect::<serde_json::Map<_, _>>();
                definitions.push(function_definition(name, description, json!({
                    "type":"object", "properties":properties, "required": fields, "additionalProperties": false
                })));
            }
        }
        if self.can_write() {
            definitions.push(function_definition("edit_file","修改词句、代码或追加内容。先 read_file，再将唯一的整段原文 old_text 替换为 new_text，保留其余内容。片段各最多 64 KiB。",json!({
                "type":"object","properties":{
                    "path":{"type":"string"},"old_text":{"type":"string","minLength":1},
                    "new_text":{"type":"string"}
                },"required":["path","old_text","new_text"],"additionalProperties":false
            })));
            definitions.push(function_definition("edit_range","仅用于重写长段。先用 read_file 完整读取文件。逐字复制原段开头和结尾，两端须唯一、按序且不重叠。用 new_text 替换整段，包含两端。短句用 edit_file。",json!({
                "type":"object","properties":{
                    "path":{"type":"string"},
                    "start_text":{"type":"string","minLength":1,"description":"待删原段的开头"},
                    "end_text":{"type":"string","minLength":1,"description":"待删原段的结尾"},
                    "new_text":{"type":"string","description":"替换后的完整段落"}
                },"required":["path","start_text","end_text","new_text"],"additionalProperties":false
            })));
        }
        if self.read_root.is_some() {
            definitions.push(function_definition("search_files","在项目内按字面量搜索文本，返回相对路径、行号和摘要。files_only=true 时按路径筛选，空 query 列出文件。可用 path 指定文件或子目录。跳过隐藏项及常用构建、依赖目录。最多 50 项。",json!({
                "type":"object","properties":{"path":{"type":"string"},"query":{"type":"string"},"files_only":{"type":"boolean"}},"required":["query"],"additionalProperties":false
            })));
            definitions.push(function_definition("read_file","读取工作目录内 UTF-8 相对路径文件，最多返回 64 KiB。较大文件（最大 2 MiB）按行读取，起止行从 1 开始且含末行。",json!({
                "type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},"end_line":{"type":"integer","minimum":1}},"required":["path"],"additionalProperties":false
            })));
        }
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
        let skill_names = self
            .loadable_skills()
            .map(|(name, _)| name)
            .collect::<Vec<_>>();
        if !skill_names.is_empty() {
            definitions.push(function_definition("load_skill","按名称加载已授权的技能说明，相关任务开始时先读取。", json!({
                "type":"object","properties":{"name":{"type":"string","enum":skill_names}},"required":["name"],"additionalProperties":false
            })));
        }
        self.notes.definitions(&mut definitions, self.memory_update);
        definitions.extend(self.mcp.definitions().cloned());
        Value::Array(definitions)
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

    fn supports_parallel(&self, name: &str) -> bool {
        match name {
            "read_file" => self.read_root.is_some(),
            _ => self.mcp.supports_parallel(name),
        }
    }
}

fn function_definition(name: &str, description: &str, parameters: impl Serialize) -> Value {
    json!({ "type": "function", "name": name, "description": description, "parameters": parameters, "strict": false })
}

pub(crate) struct ToolRequest<'a> {
    pub(crate) call_id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) arguments: &'a str,
}

impl ToolRequest<'_> {
    pub(crate) fn detail(&self, root: Option<&str>) -> Option<String> {
        let args: Value = serde_json::from_str(self.arguments).ok()?;
        match self.name {
            "run_command" | "start_service" => {
                Some(json!({"command":args.get("command")?.as_str()?,"cwd":root}).to_string())
            }
            "read_file" | "write_file" | "edit_file" | "edit_range" | "delete_file"
            | "move_file" => {
                Some(json!({"path":args.get("path")?.as_str()?, "root":root}).to_string())
            }
            "search_files" => {
                Some(json!({"root":root,"path":args["path"].as_str().unwrap_or(".")}).to_string())
            }
            "load_skill" | "read_memory" | "write_memory" => {
                Some(args.get("name")?.as_str()?.to_owned())
            }
            DELEGATE_TASK => Some(format!("目标助手 {}", args.get("agent_id")?.as_i64()?)),
            _ => None,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delegation {
    pub(crate) agent_id: i64,
    pub(crate) task: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    memory: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadFile {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditFile {
    path: String,
    old_text: String,
    new_text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditRange {
    path: String,
    start_text: String,
    end_text: String,
    new_text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFile {
    path: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCommand {
    command: String,
}

fn parse<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    serde_json::from_str(input).map_err(|e| format!("工具参数不是有效 JSON 或字段不符：{e}"))
}

impl TurnTools {
    pub(crate) fn inherit(&mut self, parent: i64, snapshot: &ToolSnapshot, read_only: bool) {
        self.parent = Some(DelegatedGrants {
            agent_id: parent,
            memory: snapshot.memory_update && !read_only,
            command: snapshot.command_root.is_some(),
            read_only,
            read: snapshot.read_root.is_some(),
            write: snapshot.write_root.is_some() && !read_only,
        });
    }

    pub(crate) fn track(&mut self, run: i64) {
        self.files = Arc::new(files::FileAccess::tracked(self.store.clone(), run));
    }

    pub(crate) fn isolate(&mut self, root: Option<String>) {
        self.files = Default::default();
        self.isolated = root;
        if let Some(limit) = &mut self.parent {
            limit.memory = false;
            if self.isolated.is_none() {
                limit.write = false;
                limit.read = false;
            }
        }
    }

    pub(crate) fn proposals(&self) -> Result<Vec<Proposal>, String> {
        match &self.isolated {
            Some(root) => self.files.proposals(root).map_err(|e| e.to_string()),
            None => Ok(Vec::new()),
        }
    }

    pub(crate) fn allow_publish(
        &self,
        writers: &std::collections::BTreeSet<i64>,
        roles: &[Temporary],
    ) -> Result<(), String> {
        let valid = || -> rusqlite::Result<bool> {
            let parent = self.effective_policy()?;
            if !parent.delegate_task
                || !parent.read_file
                || !parent.write_file
                || !self.attached()?
            {
                return Ok(false);
            }
            let settings = self.store.agent(self.agent_id)?.settings;
            if roles
                .iter()
                .any(|role| !role.permitted_by(&settings.preferences))
            {
                return Ok(false);
            }
            for id in writers {
                let policy = self.store.effective_tools(*id, self.project)?;
                let allowed = if *id == self.agent_id {
                    settings.preferences.allow_temporary
                } else {
                    settings
                        .preferences
                        .permits_target(*id, &self.store.agent(*id)?.settings.model)
                };
                if !allowed || !policy.read_file || !policy.write_file {
                    return Ok(false);
                }
            }
            Ok(true)
        };
        if !valid().map_err(|e| e.to_string())? {
            return Err("合并前工作目录、协作成员或读写授权已变更，未发布".into());
        }
        Ok(())
    }

    fn permits_child(&self, parent: i64) -> rusqlite::Result<bool> {
        let prefs = self.store.agent(parent)?.settings.preferences;
        if let Some(role) = &self.temporary {
            return Ok(parent == self.agent_id && role.permitted_by(&prefs));
        }
        Ok(prefs.permits_target(
            self.agent_id,
            &self.store.agent(self.agent_id)?.settings.model,
        ))
    }

    pub(crate) fn check_temporary(&self) -> Result<(), String> {
        if let Some(role) = &self.temporary {
            let policy = self
                .store
                .effective_tools(self.agent_id, self.project)
                .map_err(|e| e.to_string())?;
            if !policy.delegate_task
                || !self
                    .permits_child(self.agent_id)
                    .map_err(|e| e.to_string())?
                || (!role.skills.is_empty() && !policy.read_file)
                || (self.workspace.is_some() && !self.attached().map_err(|e| e.to_string())?)
            {
                return Err("临时助手、模型、技能或工作目录授权已变更".into());
            }
        }
        Ok(())
    }

    pub(crate) fn delivery_text(&self, path: &str) -> Result<String, String> {
        let root = self.isolated.as_deref().ok_or("交付检查缺少独立工作目录")?;
        if !self
            .effective_policy()
            .map_err(|e| e.to_string())?
            .read_file
            || !self.attached().map_err(|e| e.to_string())?
        {
            return Err("交付检查需要工作目录读取权限".into());
        }
        files::read(root, path).map_err(|e| format!("无法读取 {path} · {e}"))
    }

    pub(crate) fn check_text(
        &self,
        check: &crate::agent::OutputCheck,
        before: Option<&str>,
    ) -> Result<String, String> {
        check.evaluate(&self.delivery_text(&check.path)?, before)
    }

    pub(crate) fn inspected(&self, path: &str) -> bool {
        self.isolated
            .as_deref()
            .is_some_and(|root| self.files.inspected(root, path))
    }

    pub(crate) fn delivery_feedback(
        &self,
        check: &crate::agent::OutputCheck,
        before: Option<&str>,
        result: String,
    ) -> String {
        let text = self.delivery_text(&check.path);
        match text.as_deref().map_err(Clone::clone).and_then(|body|check.evaluate(body, before)) {
            Ok(report)=>json!({"result":result,"check_passed":true,"check":report,
                "next":"检查已通过。完成本步骤后用一句话交接，由后续步骤复核。"}),
            Err(reason)=>json!({"result":result,"check_passed":false,"check":reason,
                "old_text":text.as_ref().ok().map(|s|check.anchors(s)),
                "next":"按失败原因修复候选文件再交接。old_text 提供可用于 edit_file 定位的唯一片段。"}),
        }.to_string()
    }

    fn effective_policy(&self) -> rusqlite::Result<ToolPolicy> {
        let mut policy = self.store.effective_tools(self.agent_id, self.project)?;
        if let Some(limit) = self.parent {
            let mut parent = self.store.effective_tools(limit.agent_id, self.project)?;
            parent.delegate_task &= self.permits_child(limit.agent_id)?;
            policy.memory_update &= limit.memory && parent.memory_update && parent.delegate_task;
            policy.read_file &= limit.read && parent.read_file && parent.delegate_task;
            policy.write_file &=
                self.isolated.is_some() && limit.write && parent.write_file && parent.delegate_task;
            policy.run_command &= self.isolated.is_some()
                && !limit.read_only
                && limit.command
                && policy.read_file
                && parent.run_command
                && parent.delegate_task
                && self
                    .store
                    .project_rules(self.agent_id, self.project)?
                    .child_commands
                && self
                    .store
                    .project_rules(limit.agent_id, self.project)?
                    .child_commands;
            policy.delegate_task &=
                parent.delegate_task && self.preferences.max_depth > 1 && !limit.read_only;
            if let Some(role) = &self.temporary {
                policy.run_command &= role.commands;
                policy.memory_update = false;
                policy.delegate_task = false;
            }
        }
        Ok(policy)
    }

    fn mcp_allowed(&self) -> rusqlite::Result<bool> {
        let rules = self.store.project_rules(self.agent_id, self.project)?;
        if !rules.mcp {
            return Ok(false);
        }
        let Some(parent) = self.parent else {
            return Ok(self.isolated.is_none());
        };
        if self.isolated.is_none()
            || parent.read_only
            || !rules.child_mcp
            || self.temporary.as_ref().is_some_and(|role| !role.mcp)
        {
            return Ok(false);
        }
        let prior = self.store.project_rules(parent.agent_id, self.project)?;
        Ok(prior.mcp
            && prior.child_mcp
            && self
                .store
                .effective_tools(parent.agent_id, self.project)?
                .delegate_task
            && self.permits_child(parent.agent_id)?)
    }

    fn update_memory(&self, memory: String) -> Result<String, String> {
        if memory.chars().count() > MEMORY_LIMIT {
            return Err("私有记忆最多可保存 4000 个字符".into());
        }
        block_in_place(|| {
            let mut previous = self.memory.lock().unwrap();
            if !self
                .store
                .update_memory(self.agent_id, &previous, &memory)
                .map_err(|e| e.to_string())?
            {
                return Err(
                    "私有记忆已被其他回合或用户修改，请在下一回合读取最新笔记后再更新".into(),
                );
            }
            *previous = memory;
            Ok("已保存私有记忆".into())
        })
    }

    pub(crate) async fn snapshot(&self, scope: ToolScope) -> rusqlite::Result<ToolSnapshot> {
        let allow_delegation = scope == ToolScope::WithDelegation;
        let read_only_phase = matches!(scope, ToolScope::Review | ToolScope::Summary);
        // 在 MCP 服务表的同一次读取中取内置权限，使两部分授权对应同一时点。
        if !read_only_phase && self.mcp_allowed()? {
            self.mcp.recover().await;
        }
        self.mcp
            .with_authorized_tools(|mut mcp| {
                let (policy, delegate_targets) = block_in_place(|| -> rusqlite::Result<_> {
                    let mut policy = self.effective_policy()?;
                    if read_only_phase || (self.isolated.is_some() && self.parent.is_none()) {
                        policy.write_file = false;
                        policy.delegate_task = false;
                        policy.memory_update = false;
                    }
                    if read_only_phase {
                        policy.run_command = false;
                        policy.auto_directory_queries = false;
                    }
                    let targets = if allow_delegation && policy.delegate_task {
                        self.store
                            .agents()?
                            .into_iter()
                            .filter(|agent| {
                                agent.id != self.agent_id
                                    && self.preferences.permits_target(agent.id, &agent.model)
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    Ok((policy, targets))
                })?;
                // 助手决定允许的操作，会话所属项目决定这些操作可以访问的目录。
                let root = self
                    .isolated
                    .as_ref()
                    .or(self.workspace_root.as_ref())
                    .filter(|_| self.attached().unwrap_or(false));
                // MCP bindings own independent connections and credentials per agent.
                if read_only_phase || !self.mcp_allowed()? {
                    mcp.clear();
                }
                let skills = if policy.read_file {
                    block_in_place(|| skills::discover(root.map(String::as_str), &self.preferences))
                } else {
                    BTreeMap::new()
                };
                let notes = block_in_place(|| {
                    notes::Notes::index(
                        self.store
                            .documents
                            .as_deref()
                            .filter(|_| self.temporary.is_none()),
                        self.agent_id,
                        self.preferences.personal_notes,
                        self.project.filter(|_| {
                            self.preferences.project_notes && policy.read_file && root.is_some()
                        }),
                    )
                });
                Ok(ToolSnapshot {
                    scope,
                    notes,
                    skills,
                    allow_temporary: allow_delegation
                        && policy.delegate_task
                        && self.parent.is_none()
                        && self.preferences.allow_temporary,
                    memory_update: policy.memory_update,
                    read_root: root.filter(|_| policy.read_file).cloned(),
                    write_root: root
                        .filter(|_| {
                            policy.write_file && (self.isolated.is_none() || policy.read_file)
                        })
                        .cloned(),
                    background: self.isolated.is_none()
                        && self.parent.is_none()
                        && root.is_some()
                        && policy.run_command
                        && self.commands.is_some(),
                    command_root: root
                        .filter(|_| policy.run_command && self.commands.is_some())
                        .cloned(),
                    auto_directory_queries: policy.auto_directory_queries,
                    delegate_targets,
                    mcp,
                })
            })
            .await
    }

    pub(crate) async fn call_batch(
        &self,
        run_id: i64,
        requests: &[ToolRequest<'_>],
        snapshot: &ToolSnapshot,
    ) -> rusqlite::Result<Vec<String>> {
        let mut results = Vec::with_capacity(requests.len());
        for group in requests.chunk_by(|a, b| {
            snapshot.supports_parallel(a.name) && snapshot.supports_parallel(b.name)
        }) {
            let pending = group.iter().map(|request| async move {
                let detail =
                    request.detail(self.isolated.as_deref().or(self.workspace_root.as_deref()));
                let step = self.store.begin_step(
                    run_id,
                    self.agent_id,
                    "tool",
                    request.name,
                    Some(request.call_id),
                    detail.as_deref(),
                )?;
                let mut change = None;
                let result = self
                    .call(request, snapshot, step, run_id, &mut change)
                    .await;
                let failed = result.is_err()
                    || request.name == "run_command"
                        && result
                            .as_ref()
                            .ok()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .is_some_and(|v| v["success"] == false);
                let text = result.unwrap_or_else(|error| json!({"error":error}).to_string());
                let audit = match request.name {
                    "write_file" | "edit_file" | "edit_range" | "move_file" | "delete_file" => {
                        Some(change.unwrap_or_else(|| text.clone()))
                    }
                    "run_command" | "start_service" | "stop_service" => Some(text.clone()),
                    "read_file" | "search_files" | "load_skill" | "read_memory"
                    | "write_memory"
                        if failed =>
                    {
                        Some(text.clone())
                    }
                    "read_file" | "search_files" | "load_skill" | "read_memory" => {
                        Some(format!("已读取 {} 字节", text.len()))
                    }
                    _ => None,
                };
                self.store.finish_tool(
                    step,
                    if failed && text.contains("结果未知") {
                        "unknown"
                    } else if failed {
                        "failed"
                    } else {
                        "completed"
                    },
                    audit.as_deref(),
                    &text,
                )?;
                Ok::<_, rusqlite::Error>(text)
            });
            for result in join_all(pending).await {
                results.push(result?);
            }
        }
        Ok(results)
    }

    fn attached(&self) -> rusqlite::Result<bool> {
        let Some((project, space)) = self.workspace else {
            return Ok(false);
        };
        Ok(self
            .store
            .project_workspaces(project)?
            .iter()
            .any(|w| w.id == space && Some(&w.root) == self.workspace_root.as_ref()))
    }

    async fn call(
        &self,
        request: &ToolRequest<'_>,
        snapshot: &ToolSnapshot,
        step: i64,
        run_id: i64,
        change: &mut Option<String>,
    ) -> Result<String, String> {
        let capture = |report: files::FileChange| {
            *change = serde_json::to_string(&report).ok();
            report.summary
        };
        let args = request.arguments;
        if matches!(
            request.name,
            "read_file"
                | "search_files"
                | "write_file"
                | "edit_file"
                | "edit_range"
                | "delete_file"
                | "move_file"
                | "load_skill"
                | "run_command"
                | "start_service"
                | "service_output"
                | "stop_service"
        ) && self.workspace.is_some()
            && !self.attached().map_err(|e| e.to_string())?
        {
            return Err("工作空间已解除关联".into());
        }
        {
            let policy = block_in_place(|| self.effective_policy()).map_err(|e| e.to_string())?;
            let allowed = match request.name {
                "read_file" | "search_files" | "load_skill" => policy.read_file,
                "write_file" => policy.write_file,
                "edit_file" | "edit_range" | "move_file" | "delete_file" => {
                    policy.read_file && policy.write_file
                }
                "memory_update" | "write_memory" => policy.memory_update,
                "read_memory" => self.temporary.is_none(),
                "run_command" | "start_service" | "service_output" | "stop_service" => {
                    policy.run_command
                }
                _ => self.mcp_allowed().map_err(|e| e.to_string())?,
            };
            if !allowed {
                return Err(format!("本次请求没有可用的已授权工具 {}", request.name));
            }
        }

        match request.name {
            "read_memory" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Document {
                    name: String,
                }
                let name = parse::<Document>(args)?.name;
                block_in_place(|| {
                    let agent = self.store.agent(self.agent_id).map_err(|e| e.to_string())?;
                    let prefs = agent.settings.preferences;
                    if name.starts_with("personal/") && !prefs.personal_notes {
                        return Err("个人记忆授权已撤销".into());
                    }
                    if name.starts_with("project/")
                        && (!prefs.project_notes
                            || !self.attached().map_err(|e| e.to_string())?
                            || !self
                                .effective_policy()
                                .map_err(|e| e.to_string())?
                                .read_file)
                    {
                        return Err("项目记忆授权已撤销".into());
                    }
                    snapshot.notes.read(&name)
                })
            }
            "write_memory" if snapshot.memory_update => {
                block_in_place(|| snapshot.notes.write(&self.cancel, parse(args)?))
            }
            "memory_update" if snapshot.memory_update => {
                let Memory { memory } = parse(args)?;
                self.update_memory(memory)
            }
            "search_files" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct SearchFiles {
                    path: Option<String>,
                    query: String,
                    #[serde(default)]
                    files_only: bool,
                }
                let input: SearchFiles = parse(args)?;
                let root = snapshot
                    .read_root
                    .clone()
                    .ok_or("本次请求没有可用的已授权工具 search_files")?;
                let cancel = self.cancel.clone();
                tokio::task::spawn_blocking(move || {
                    files::search(
                        &root,
                        input.path.as_deref().unwrap_or(""),
                        &input.query,
                        input.files_only,
                        &cancel,
                    )
                })
                .await
                .map_err(|e| e.to_string())?
                .map(|v| v.to_string())
                .map_err(|e| format!("搜索失败：{e}"))
            }
            "read_file" => {
                let root = snapshot
                    .read_root
                    .clone()
                    .ok_or("本次请求没有可用的已授权工具 read_file")?;
                let ReadFile {
                    path,
                    start_line,
                    end_line,
                } = parse(args)?;
                let files = self.files.clone();
                tokio::task::spawn_blocking(move || {
                    files.read_file(&root, &path, start_line, end_line)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("读取文件失败：{e}"))
            }
            "load_skill" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct LoadSkill {
                    name: String,
                }
                let input: LoadSkill = parse(args)?;
                snapshot
                    .loadable_skills()
                    .find_map(|(name, skill)| (*name == input.name).then_some(skill))
                    .ok_or("未发现或未授权该技能")?
                    .body
                    .clone()
            }
            "move_file" | "delete_file" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Relocate {
                    path: String,
                    destination: Option<String>,
                }
                let input: Relocate = parse(args)?;
                if (request.name == "move_file") != input.destination.is_some() {
                    return Err("移动目标参数错误".into());
                }
                let root = snapshot
                    .write_root
                    .as_deref()
                    .filter(|_| snapshot.read_root.is_some())
                    .ok_or("未授权工作空间")?;
                block_in_place(|| {
                    self.files.relocate(
                        root,
                        &input.path,
                        input.destination.as_deref(),
                        &self.cancel,
                    )
                })
            }
            "edit_file" | "edit_range" => {
                let root = snapshot
                    .write_root
                    .as_deref()
                    .filter(|_| snapshot.read_root.is_some())
                    .ok_or_else(|| format!("本次请求没有可用的已授权工具 {}", request.name))?;
                let (path, old_text, end_text, new_text) = if request.name == "edit_range" {
                    let range: EditRange = parse(args)?;
                    (
                        range.path,
                        range.start_text,
                        Some(range.end_text),
                        range.new_text,
                    )
                } else {
                    let edit: EditFile = parse(args)?;
                    (edit.path, edit.old_text, None, edit.new_text)
                };
                block_in_place(|| {
                    self.files.edit(
                        root,
                        &path,
                        &old_text,
                        end_text.as_deref(),
                        &new_text,
                        &self.cancel,
                    )
                })
                .map(capture)
                .map_err(|e| format!("修改文件失败：{e}"))
            }
            "write_file" => {
                let root = snapshot
                    .write_root
                    .clone()
                    .ok_or("本次请求没有可用的已授权工具 write_file")?;
                let WriteFile { path, content } = parse(args)?;
                block_in_place(|| self.files.write(&root, &path, &content, &self.cancel))
                    .map(capture)
                    .map_err(|e| format!("写入文件失败：{e}"))
            }
            "service_output" | "stop_service" if snapshot.background => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Session {
                    id: String,
                }
                let input: Session = parse(args)?;
                let action = if request.name == "service_output" {
                    "read"
                } else {
                    "stop"
                };
                let data = self.sessions.control(
                    self.project.ok_or("项目不可用")?,
                    &input.id,
                    Some((self.agent_id, run_id)),
                    action,
                    "",
                )?;
                Ok(data.to_string())
            }
            "run_command" | "start_service" => {
                let background = request.name == "start_service";
                if background && !snapshot.background {
                    return Err("当前上下文不能启动后台服务".into());
                }
                let (root, gate) = snapshot
                    .command_root
                    .as_deref()
                    .zip(self.commands.as_deref())
                    .ok_or("本次请求没有可用的已授权工具 run_command")?;
                let RunCommand { command } = parse(args)?;
                let current = self.effective_policy().map_err(|e| e.to_string())?;
                if !current.run_command {
                    return Err("命令权限已关闭".into());
                }
                let (project, workspace) = self.workspace.ok_or("目录未关联")?;
                let rules = self
                    .store
                    .project_rules(self.agent_id, self.project)
                    .map_err(|e| e.to_string())?;
                let preset = command::directory_query(&command)
                    .filter(|_| snapshot.auto_directory_queries && current.auto_directory_queries);
                let listed = rules.allow_commands.contains(&command);
                let external = !rules.execution.is_empty();
                if external
                    && (background
                        || !current.read_file
                        || snapshot.source().is_none()
                        || self.parent.is_some())
                {
                    return Err("外部执行要求主助手已授权读取文件，仅支持单次前台命令".into());
                }
                let isolated = external || self.isolated.is_some() || rules.sandbox || listed;
                let grant = crate::store::Grant {
                    run: run_id,
                    agent: self.agent_id,
                    project,
                    workspace,
                    command: &command,
                    isolated,
                };
                let temporary = self
                    .store
                    .temporary_grant(&grant)
                    .map_err(|e| e.to_string())?;
                let (_active, scope, automatic) = if external {
                    let description = format!(
                        "{} · 发送文件 [{}]",
                        rules.execution,
                        rules.transfer.join("、")
                    );
                    let (active, scope) = gate
                        .request(root, &command, self, true, false, Some(description))
                        .await?;
                    if scope != "once" {
                        return Err("外部执行只接受单次审批".into());
                    }
                    (Some(active), scope, false)
                } else if background {
                    let (active, _) = gate
                        .request(root, &command, self, isolated, true, None)
                        .await?;
                    (Some(active), "once".to_owned(), false)
                } else if preset.is_some() {
                    (None, "directory".to_owned(), true)
                } else if listed {
                    (None, "allowlist".to_owned(), true)
                } else if let Some(scope) = temporary {
                    (None, scope, true)
                } else {
                    let (active, scope) = gate
                        .request(root, &command, self, isolated, false, None)
                        .await?;
                    (Some(active), scope, false)
                };
                if !self.attached().map_err(|e| e.to_string())? {
                    return Err("工作空间已解除关联，命令未执行".into());
                }
                let latest = self.effective_policy().map_err(|e| e.to_string())?;
                if !latest.run_command {
                    return Err("命令权限已关闭".into());
                }
                if latest.revision != current.revision
                    || self
                        .store
                        .project_rules(self.agent_id, self.project)
                        .map_err(|e| e.to_string())?
                        .revision
                        != rules.revision
                {
                    return Err("审批期间权限发生变化，命令未执行".into());
                }
                if !automatic && scope != "once" {
                    self.store
                        .grant_command(&grant, &scope)
                        .map_err(|e| e.to_string())?;
                }
                self.store
                    .start_command(step, automatic, &scope, isolated)
                    .map_err(|e| e.to_string())?;
                if external {
                    if !latest.read_file {
                        return Err("读取权限已撤销".into());
                    }
                    return guest::execute(root, &rules, &command).await;
                }
                if background {
                    return self
                        .sessions
                        .start(
                            self.store.clone(),
                            project,
                            workspace,
                            self.agent_id,
                            Some(run_id),
                            root,
                            &command,
                            isolated,
                        )
                        .map(|v| v.to_string());
                }
                let shell_args = ["-c", command.as_str()];
                let (program, args) = preset.unwrap_or(("/bin/sh", &shell_args));
                command::execute(root, program, args, isolated).await
            }
            name => {
                let _permit = snapshot.mcp.permit(name).await?;
                if !self.mcp_allowed().map_err(|e| e.to_string())?
                    || !self.mcp.authorized(name, &snapshot.mcp).await
                {
                    return Err(format!("本次请求没有可用的已授权工具 {name}，调用未发出"));
                }
                snapshot.mcp.call(name, &parse(args)?).await
            }
        }
    }
}
