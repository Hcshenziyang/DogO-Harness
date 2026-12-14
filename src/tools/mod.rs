mod command;
mod files;
mod mcp;

use crate::{
    agent::{AgentSummary, MEMORY_LIMIT, Preferences, SkillMode},
    store::SqliteStore,
};
pub(crate) use command::CommandGate;
pub(crate) use files::{Proposal, RunCancellation, WorkspaceBatch, normalize_root, skills};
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
    pub echo: bool,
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
    store: SqliteStore,
    agents: Mutex<BTreeMap<i64, Arc<McpClient>>>,
}

impl AgentToolRegistry {
    pub(crate) fn new(store: SqliteStore) -> Self {
        Self {
            store,
            agents: Mutex::default(),
        }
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
        agent_id: i64,
        memory: &str,
        workspace_root: Option<String>,
        commands: Option<Arc<CommandGate>>,
        cancel: Arc<RunCancellation>,
    ) -> rusqlite::Result<TurnTools> {
        Ok(TurnTools {
            mcp: self.agent(agent_id)?,
            agent_id,
            parent: None,
            files: Default::default(),
            cancel,
            store: self.store.clone(),
            memory: Mutex::new(memory.to_owned()),
            isolated: None,
            workspace_root,
            workspace: None,
            preferences: Preferences::default(),
            commands,
        })
    }

    pub(crate) async fn shutdown(&self) {
        let agents = std::mem::take(&mut *self.agents.lock().unwrap());
        for agent in agents.into_values() {
            agent.shutdown().await;
        }
    }
}

#[derive(Clone, Copy)]
struct DelegatedGrants {
    agent_id: i64,
    echo: bool,
    memory: bool,
    read: bool,
    write: bool,
}

pub(crate) struct TurnTools {
    cancel: Arc<RunCancellation>,
    parent: Option<DelegatedGrants>,
    files: Arc<files::FileAccess>,
    agent_id: i64,
    store: SqliteStore,
    mcp: Arc<McpClient>,
    memory: Mutex<String>,
    workspace_root: Option<String>,
    isolated: Option<String>,
    pub(crate) workspace: Option<(i64, i64)>,
    pub(crate) preferences: Preferences,
    commands: Option<Arc<CommandGate>>,
}

pub(crate) struct ToolSnapshot {
    skills: BTreeMap<String, (String, String)>,
    echo: bool,
    memory_update: bool,
    read_root: Option<String>,
    write_root: Option<String>,
    command_root: Option<String>,
    auto_directory_queries: bool,
    delegate_targets: Vec<AgentSummary>,
    mcp: mcp::McpTools,
}

impl ToolSnapshot {
    pub(crate) fn can_write(&self) -> bool {
        self.write_root.is_some() && self.read_root.is_some()
    }
    pub(crate) fn source(&self) -> Option<&str> {
        self.read_root.as_deref()
    }
    pub(crate) fn permits_agent(&self, id: i64) -> bool {
        self.delegate_targets.iter().any(|a| a.id == id)
    }
    pub(crate) fn definitions(&self) -> Value {
        let mut definitions = Vec::new();
        for (enabled, name, description, fields) in [
            (self.echo, "echo", "原样返回文字", &["text"][..]),
            (
                self.memory_update,
                "memory_update",
                "用完整笔记更新本助手的私有记忆，最多 4000 字符，后续对话回合可见",
                &["memory"][..],
            ),
            (
                self.read_root.is_some() && self.write_root.is_some(),
                "edit_file",
                "先 read_file，再精确替换文件中唯一出现的 old_text 为 new_text，保留其余内容。支持 2 MiB 以内文本，片段最多各 64 KiB。",
                &["path", "old_text", "new_text"][..],
            ),
            (
                self.write_root.is_some(),
                "write_file",
                "在已有目录下创建 UTF-8 文本，最多 64 KiB。替换已有文件前必须先完整 read_file，局部修改优先 edit_file。",
                &["path", "content"][..],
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
        if self.read_root.is_some() {
            definitions.push(function_definition("search_files","在项目内按字面量搜索代码，返回相对路径、行号和摘要。files_only=true 时按路径筛选，空 query 列出文件。可用 path 指定子目录。跳过隐藏项及常用构建、依赖目录。最多 50 项。",json!({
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
        if !self.skills.is_empty() {
            definitions.push(function_definition("load_skill","按名称加载已发现的工作区技能说明，相关任务开始时先读取。", json!({
                "type":"object","properties":{"name":{"type":"string","enum":self.skills.keys().collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false
            })));
        }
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
        let mut instructions = format!(
            "{base}\n\n当前工作区技能。根据任务匹配描述，通过 load_skill 读取适用的技能说明再执行。\n"
        );
        let mut requested = input
            .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '$' | '_' | '-')))
            .filter_map(|s| s.strip_prefix('$'))
            .filter(|s| self.skills.contains_key(*s))
            .collect::<Vec<_>>();
        if prefs.skill_mode == SkillMode::Pinned {
            requested.extend(prefs.skills.iter().map(String::as_str));
        }
        let mut remaining = 16_384usize;
        for (name, (_, description)) in &self.skills {
            instructions.push_str(&format!("- {name}: {description}\n"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for name in requested {
            if !seen.insert(name) {
                continue;
            }
            let Some((path, _)) = self.skills.get(name) else {
                continue;
            };
            if let Some(root) = &self.read_root
                && let Ok(body) = files::read(root, path)
                && body.len() <= remaining
            {
                remaining -= body.len();
                instructions.push_str(&format!("用户引用的技能 {name}：\n{body}\n"));
            } else {
                instructions.push_str(&format!(
                    "技能 {name} 尚未附上正文，执行前请调用 load_skill 读取。\n"
                ));
            }
        }
        instructions
    }

    fn supports_parallel(&self, name: &str) -> bool {
        match name {
            "echo" => self.echo,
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
            "run_command" => {
                Some(json!({"command":args.get("command")?.as_str()?,"cwd":root}).to_string())
            }
            "read_file" | "write_file" | "edit_file" => {
                Some(json!({"path":args.get("path")?.as_str()?, "root":root}).to_string())
            }
            "search_files" => {
                Some(json!({"root":root,"path":args["path"].as_str().unwrap_or(".")}).to_string())
            }
            "load_skill" => Some(args.get("name")?.as_str()?.to_owned()),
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
struct Echo {
    text: String,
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
            echo: snapshot.echo,
            memory: snapshot.memory_update && !read_only,
            read: snapshot.read_root.is_some(),
            write: snapshot.write_root.is_some() && !read_only,
        });
    }

    pub(crate) fn isolate(&mut self, root: Option<String>) {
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
            for id in writers {
                let policy = self.store.tool_policy(*id)?;
                if !settings.preferences.permits(*id) || !policy.read_file || !policy.write_file {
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

    fn effective_policy(&self) -> rusqlite::Result<ToolPolicy> {
        let mut policy = self.store.tool_policy(self.agent_id)?;
        if let Some(limit) = self.parent {
            let mut parent = self.store.tool_policy(limit.agent_id)?;
            parent.delegate_task &= self
                .store
                .agent(limit.agent_id)?
                .settings
                .preferences
                .permits(self.agent_id);
            policy.echo &= limit.echo && parent.echo && parent.delegate_task;
            policy.memory_update &= limit.memory && parent.memory_update && parent.delegate_task;
            policy.read_file &= limit.read && parent.read_file && parent.delegate_task;
            policy.write_file &= limit.write && parent.write_file && parent.delegate_task;
            policy.run_command = false;
            policy.delegate_task = false;
        }
        Ok(policy)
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

    pub(crate) async fn snapshot(&self, allow_delegation: bool) -> rusqlite::Result<ToolSnapshot> {
        // 在 MCP 服务表的同一次读取中取内置权限，使两部分授权对应同一时点。
        self.mcp
            .with_authorized_tools(|mut mcp| {
                let (policy, delegate_targets) = block_in_place(|| -> rusqlite::Result<_> {
                    let policy = self.effective_policy()?;
                    let targets = if allow_delegation && policy.delegate_task {
                        self.store
                            .agents()?
                            .into_iter()
                            .filter(|agent| {
                                agent.id != self.agent_id && self.preferences.permits(agent.id)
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
                if self.parent.is_some() {
                    mcp.clear();
                }
                let mut skills = if let Some(root) = root
                    .filter(|_| policy.read_file && self.preferences.skill_mode != SkillMode::Off)
                {
                    block_in_place(|| files::skills(root)).unwrap_or_default()
                } else {
                    BTreeMap::new()
                };
                if matches!(
                    self.preferences.skill_mode,
                    SkillMode::Selected | SkillMode::Pinned
                ) {
                    skills.retain(|name, _| self.preferences.skills.contains(name));
                }
                Ok(ToolSnapshot {
                    skills,
                    echo: policy.echo,
                    memory_update: policy.memory_update,
                    read_root: root.filter(|_| policy.read_file).cloned(),
                    write_root: root
                        .filter(|_| {
                            policy.write_file && (self.isolated.is_none() || policy.read_file)
                        })
                        .cloned(),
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
                let result = self.call(request, snapshot, step, &mut change).await;
                let failed = result.is_err()
                    || request.name == "run_command"
                        && result
                            .as_ref()
                            .ok()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .is_some_and(|v| v["success"] == false);
                let text = result.unwrap_or_else(|error| json!({"error":error}).to_string());
                let audit = match request.name {
                    "write_file" | "edit_file" => Some(change.unwrap_or_else(|| text.clone())),
                    "run_command" => Some(text.clone()),
                    "read_file" | "search_files" | "load_skill" if failed => Some(text.clone()),
                    "read_file" | "search_files" | "load_skill" => {
                        Some(format!("已读取 {} 字节", text.len()))
                    }
                    _ => None,
                };
                self.store.update_step(
                    step,
                    if failed { "failed" } else { "completed" },
                    audit.as_deref(),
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
                | "load_skill"
                | "run_command"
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
                "edit_file" => policy.read_file && policy.write_file,
                "echo" => policy.echo,
                "memory_update" => policy.memory_update,
                "run_command" => policy.run_command,
                _ => self.parent.is_none(),
            };
            if !allowed {
                return Err(format!("本次请求没有可用的已授权工具 {}", request.name));
            }
        }

        match request.name {
            "echo" if snapshot.echo => Ok(parse::<Echo>(args)?.text),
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
                let (path, _) = snapshot
                    .skills
                    .get(&input.name)
                    .ok_or("未发现该工作区技能")?;
                let root = snapshot.read_root.as_deref().ok_or("工作区读取未授权")?;
                block_in_place(|| files::read(root, path)).map_err(|e| e.to_string())
            }
            "edit_file" => {
                let root = snapshot
                    .write_root
                    .as_deref()
                    .filter(|_| snapshot.read_root.is_some())
                    .ok_or("本次请求没有可用的已授权工具 edit_file")?;
                let EditFile {
                    path,
                    old_text,
                    new_text,
                } = parse(args)?;
                block_in_place(|| {
                    self.files
                        .edit(root, &path, &old_text, &new_text, &self.cancel)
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
            "run_command" => {
                let (root, gate) = snapshot
                    .command_root
                    .as_deref()
                    .zip(self.commands.as_deref())
                    .ok_or("本次请求没有可用的已授权工具 run_command")?;
                let RunCommand { command } = parse(args)?;
                let policy = || {
                    block_in_place(|| self.store.tool_policy(self.agent_id))
                        .map_err(|e| e.to_string())
                };
                let current = policy()?;
                if !current.run_command {
                    return Err("命令权限已关闭".into());
                }
                let preset = command::directory_query(&command)
                    .filter(|_| snapshot.auto_directory_queries && current.auto_directory_queries);
                let _active = if preset.is_some() {
                    None
                } else {
                    let active = gate.request(root, &command).await?;
                    if !self.attached().map_err(|e| e.to_string())? {
                        return Err("工作空间已解除关联，命令未执行".into());
                    }
                    // 等待用户期间可能撤销权限。
                    if !policy()?.run_command {
                        return Err("命令权限已关闭".into());
                    }
                    Some(active)
                };
                self.store
                    .start_command(step, preset.is_some())
                    .map_err(|e| e.to_string())?;
                let shell_args = ["-c", command.as_str()];
                let (program, args) = preset.unwrap_or(("/bin/sh", &shell_args));
                command::execute(root, program, args).await
            }
            name => {
                if !self.mcp.authorized(name, &snapshot.mcp).await {
                    return Err(format!("本次请求没有可用的已授权工具 {name}，调用未发出"));
                }
                snapshot.mcp.call(name, &parse(args)?).await
            }
        }
    }
}
