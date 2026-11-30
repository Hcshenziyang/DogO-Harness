mod files;
mod mcp;

use crate::{
    agent::{AgentSummary, MEMORY_LIMIT},
    store::SqliteStore,
};
pub(crate) use files::normalize_root;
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
    ) -> rusqlite::Result<TurnTools> {
        Ok(TurnTools {
            mcp: self.agent(agent_id)?,
            agent_id,
            store: self.store.clone(),
            memory: Mutex::new(memory.to_owned()),
            workspace_root,
        })
    }

    pub(crate) async fn shutdown(&self) {
        let agents = std::mem::take(&mut *self.agents.lock().unwrap());
        for agent in agents.into_values() {
            agent.shutdown().await;
        }
    }
}

pub(crate) struct TurnTools {
    agent_id: i64,
    store: SqliteStore,
    mcp: Arc<McpClient>,
    memory: Mutex<String>,
    workspace_root: Option<String>,
}

pub(crate) struct ToolSnapshot {
    echo: bool,
    memory_update: bool,
    read_root: Option<String>,
    write_root: Option<String>,
    delegate_targets: Vec<AgentSummary>,
    mcp: mcp::McpTools,
}

impl ToolSnapshot {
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
                self.read_root.is_some(),
                "read_file",
                "读取工作目录内的 UTF-8 文本，path 为相对路径，最多 64 KiB",
                &["path"][..],
            ),
            (
                self.write_root.is_some(),
                "write_file",
                "在工作目录内创建或替换 UTF-8 文本，path 为相对路径，父目录须已存在，最多 64 KiB",
                &["path", "content"][..],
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
        if !self.delegate_targets.is_empty() {
            let names: Vec<_> = self
                .delegate_targets
                .iter()
                .map(|agent| format!("{}={}", agent.id, agent.name))
                .collect();
            let ids: Vec<_> = self.delegate_targets.iter().map(|agent| agent.id).collect();
            definitions.push(function_definition(DELEGATE_TASK,
                &format!("将一项独立任务交给另一助手，接收它的最终答复。子助手仅收到 task 并使用自己的工具。可选助手：{}", names.join("、")),
                json!({
                    "type": "object",
                    "properties": { "agent_id": {"type":"integer","enum":ids}, "task":{"type":"string"} },
                    "required": ["agent_id","task"], "additionalProperties": false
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
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteFile {
    path: String,
    content: String,
}

fn parse<T: DeserializeOwned>(input: &str) -> Result<T, String> {
    serde_json::from_str(input).map_err(|e| format!("工具参数不是有效 JSON 或字段不符：{e}"))
}

impl TurnTools {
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
            .with_authorized_tools(|mcp| {
                let (policy, delegate_targets) = block_in_place(|| -> rusqlite::Result<_> {
                    let policy = self.store.tool_policy(self.agent_id)?;
                    let targets = if allow_delegation && policy.delegate_task {
                        self.store
                            .agents()?
                            .into_iter()
                            .filter(|agent| agent.id != self.agent_id)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    Ok((policy, targets))
                })?;
                // 助手决定允许的操作，会话所属项目决定这些操作可以访问的目录。
                let root = self.workspace_root.as_ref();
                Ok(ToolSnapshot {
                    echo: policy.echo,
                    memory_update: policy.memory_update,
                    read_root: root.filter(|_| policy.read_file).cloned(),
                    write_root: root.filter(|_| policy.write_file).cloned(),
                    delegate_targets,
                    mcp,
                })
            })
            .await
    }

    pub(crate) async fn call_batch(
        &self,
        requests: &[ToolRequest<'_>],
        snapshot: &ToolSnapshot,
    ) -> Vec<String> {
        let mut results = Vec::with_capacity(requests.len());
        for group in requests.chunk_by(|a, b| {
            snapshot.supports_parallel(a.name) && snapshot.supports_parallel(b.name)
        }) {
            let pending = group.iter().map(|request| self.call(request, snapshot));
            for result in join_all(pending).await {
                results.push(result.unwrap_or_else(|error| json!({ "error": error }).to_string()));
            }
        }
        results
    }

    async fn call(
        &self,
        request: &ToolRequest<'_>,
        snapshot: &ToolSnapshot,
    ) -> Result<String, String> {
        let args = request.arguments;
        match request.name {
            "echo" if snapshot.echo => Ok(parse::<Echo>(args)?.text),
            "memory_update" if snapshot.memory_update => {
                let Memory { memory } = parse(args)?;
                self.update_memory(memory)
            }
            "read_file" => {
                let root = snapshot
                    .read_root
                    .clone()
                    .ok_or("本次请求没有可用的已授权工具 read_file")?;
                let ReadFile { path } = parse(args)?;
                tokio::task::spawn_blocking(move || files::read(&root, &path))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| format!("读取文件失败：{e}"))
            }
            "write_file" => {
                let root = snapshot
                    .write_root
                    .clone()
                    .ok_or("本次请求没有可用的已授权工具 write_file")?;
                let WriteFile { path, content } = parse(args)?;
                tokio::task::spawn_blocking(move || files::write(&root, &path, &content))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| format!("写入文件失败：{e}"))
            }
            name => snapshot.mcp.call(name, &parse(args)?).await,
        }
    }
}
