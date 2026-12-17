mod calls;
mod config;
mod transport;

use crate::{Binding, BindingStore, Catalog, ToolGrant};
pub use calls::CallFailure;
pub use config::ServerConfig;
use rmcp::{
    RoleClient,
    service::{Peer, RunningService},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, RwLock},
    task::block_in_place,
    time::{Instant, timeout_at},
};

pub type McpError = Box<dyn Error + Send + Sync>;
/// 发现时固定的工具与连接。只可由已连接的 MCP 服务创建。
pub struct McpTool {
    name: String,
    peer: Peer<RoleClient>,
    original_name: String,
    definition: Value,
    read_only: bool,
    server_parallel: bool,
    gate: Arc<tokio::sync::Semaphore>,
}

struct McpServer {
    gate: Arc<tokio::sync::Semaphore>,
    retry: Option<Instant>,
    service: RunningService<RoleClient, ()>,
    config: ServerConfig,
    tools: BTreeMap<String, Arc<McpTool>>,
}

impl McpServer {
    fn connected(&self) -> bool {
        !self.service.is_closed() && !self.service.peer().is_transport_closed()
    }

    async fn close(mut self) {
        let _ = self
            .service
            .close_with_timeout(Duration::from_secs(2))
            .await;
    }

    async fn connect(name: &str, config: ServerConfig) -> Result<Self, McpError> {
        if !(1..=64).contains(&config.max_concurrency) {
            return Err("MCP 并发上限必须为 1 到 64".into());
        }
        if config
            .profile_key
            .as_ref()
            .is_some_and(|key| key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("凭据标识无效".into());
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        let timed_out = |_| format!("MCP 服务 {name} 握手或获取工具清单超时");
        let service = timeout_at(deadline, transport::connect(config.transport.clone()))
            .await
            .map_err(timed_out)?
            .map_err(|e| format!("MCP 服务 {name} 连接失败：{e}"))?;
        let mut server = Self {
            gate: Arc::new(tokio::sync::Semaphore::new(config.max_concurrency)),
            retry: None,
            service,
            config,
            tools: BTreeMap::new(),
        };
        let discovery = match timeout_at(deadline, server.discover(name)).await {
            Ok(result) => result,
            Err(elapsed) => Err(timed_out(elapsed).into()),
        };
        if let Err(error) = discovery {
            server.close().await;
            return Err(error);
        }
        Ok(server)
    }

    async fn discover(&mut self, name: &str) -> Result<(), McpError> {
        let remote_tools = self
            .service
            .list_all_tools()
            .await
            .map_err(|e| format!("MCP 服务 {name} 获取工具清单失败：{e}"))?;
        for tool in remote_tools {
            let original_name = tool.name.into_owned();
            let suffix: String = original_name
                .chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                        ch
                    } else {
                        '_'
                    }
                })
                .collect();
            let public = format!("mcp__{name}__{suffix}");
            if suffix.is_empty() || public.len() > 64 || self.tools.contains_key(&public) {
                return Err(format!("MCP 工具无法使用名称 {public}").into());
            }
            let definition = json!({
                "type": "function", "name": public,
                "description": tool.description.as_deref().unwrap_or_default(),
                "parameters": tool.input_schema.as_ref(), "strict": false
            });
            self.tools.insert(
                public.clone(),
                Arc::new(McpTool {
                    name: public,
                    peer: self.service.peer().clone(),
                    gate: self.gate.clone(),
                    original_name,
                    definition,
                    read_only: tool
                        .annotations
                        .is_some_and(|h| h.read_only_hint == Some(true)),
                    server_parallel: self.config.supports_parallel_tool_calls,
                }),
            );
        }
        Ok(())
    }
}

struct Slot {
    binding: Binding,
    live: Option<McpServer>,
}

pub struct McpClient<S> {
    agent_id: i64,
    store: S,
    slots: RwLock<BTreeMap<i64, Slot>>,
    changes: Mutex<()>,
}

#[derive(Debug)]
pub struct MissingBinding;

impl std::fmt::Display for MissingBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("服务绑定不存在")
    }
}
impl Error for MissingBinding {}

fn missing() -> McpError {
    MissingBinding.into()
}

impl<S: BindingStore> McpClient<S> {
    pub fn load(agent_id: i64, store: S) -> Result<Self, S::Error> {
        let slots = store
            .bindings(agent_id)?
            .into_iter()
            .map(|binding| {
                (
                    binding.id,
                    Slot {
                        binding,
                        live: None,
                    },
                )
            })
            .collect();
        Ok(Self {
            agent_id,
            store,
            slots: RwLock::new(slots),
            changes: Mutex::new(()),
        })
    }

    pub async fn add_server(&self, name: String, config: ServerConfig) -> Result<(), McpError> {
        config::validate_name(&name)?;
        let _change = self.changes.lock().await;
        if self
            .slots
            .read()
            .await
            .values()
            .any(|s| s.binding.name == name)
        {
            return Err(format!("MCP 服务 {name} 已存在").into());
        }
        self.connect(None, name, config).await
    }

    pub async fn replace_server(
        &self,
        id: i64,
        replacement: Option<ServerConfig>,
    ) -> Result<(), McpError> {
        let _change = self.changes.lock().await;
        let (name, config) = {
            let slots = self.slots.read().await;
            let slot = slots.get(&id).ok_or_else(missing)?;
            if replacement
                .as_ref()
                .and_then(|c| c.expected_revision)
                .is_some_and(|r| r != slot.binding.revision)
            {
                return Err("服务已更新，请重新加载后再保存".into());
            }
            let config = replacement
                .or_else(|| slot.live.as_ref().map(|live| live.config.clone()))
                .ok_or("请重新填写连接配置及所需凭据")?;
            (slot.binding.name.clone(), config)
        };
        self.connect(Some(id), name, config).await
    }

    /// 握手时仍可使用旧连接。持久化与发布在同一写锁内完成，再关闭已替换的连接。
    async fn connect(
        &self,
        id: Option<i64>,
        name: String,
        config: ServerConfig,
    ) -> Result<(), McpError> {
        let live = McpServer::connect(&name, config).await?;
        let (retired, result) = {
            let mut slots = self.slots.write().await;
            match block_in_place(|| self.save_discovery(&slots, id, name, &live)) {
                Ok(binding) => {
                    let previous = slots.insert(
                        binding.id,
                        Slot {
                            binding,
                            live: Some(live),
                        },
                    );
                    (previous.and_then(|slot| slot.live), Ok(()))
                }
                Err(error) => (Some(live), Err(error)),
            }
        };
        if let Some(server) = retired {
            server.close().await;
        }
        result
    }

    fn save_discovery(
        &self,
        slots: &BTreeMap<i64, Slot>,
        id: Option<i64>,
        name: String,
        live: &McpServer,
    ) -> Result<Binding, McpError> {
        let old = id.and_then(|id| slots.get(&id));
        let mut catalog = Catalog::new();
        let transport = serde_json::to_vec(&live.config.transport)?;
        let connection = ring::digest::digest(&ring::digest::SHA256, &transport);
        use base64::Engine;
        let identity = base64::engine::general_purpose::STANDARD.encode(connection.as_ref());
        for (public, tool) in &live.tools {
            if slots.values().any(|slot| {
                Some(slot.binding.id) != id && slot.binding.catalog.contains_key(public)
            }) {
                return Err(format!("MCP 工具无法使用名称 {public}").into());
            }
            let enabled = old
                .and_then(|slot| slot.binding.catalog.get(public))
                .is_some_and(|grant| {
                    grant.enabled
                        && grant.original == tool.original_name
                        && grant.connection == identity
                });
            catalog.insert(
                public.clone(),
                ToolGrant {
                    original: tool.original_name.clone(),
                    connection: identity.clone(),
                    enabled,
                    discovered: true,
                },
            );
        }
        // 暂时撤下的工具仍可撤销授权，以原名重新出现前无法调用。
        if let Some(old) = old {
            for (public, grant) in &old.binding.catalog {
                if grant.enabled && grant.connection == identity && !catalog.contains_key(public) {
                    catalog.insert(
                        public.clone(),
                        ToolGrant {
                            discovered: false,
                            ..grant.clone()
                        },
                    );
                }
            }
        }
        let transport = match &live.config.transport {
            config::TransportConfig::Stdio { .. } => "stdio",
            config::TransportConfig::Http { .. } => "http",
        };
        let (id, revision, profile_key) = self.store.save_binding(
            self.agent_id,
            id,
            &name,
            transport,
            &catalog,
            live.config.profile_key.as_deref(),
        )?;
        Ok(Binding {
            profile_key,
            id,
            name,
            transport: transport.into(),
            revision,
            catalog,
        })
    }

    /// Re-establish only the transport before a new request. Never replay a submitted tool call.
    pub async fn recover(&self) {
        let Ok(_lock) = self.changes.try_lock() else {
            return;
        };
        let candidates = {
            let mut slots = self.slots.write().await;
            slots
                .values_mut()
                .filter_map(|slot| {
                    let live = slot.live.as_mut()?;
                    if live.connected()
                        || !live.config.auto_reconnect
                        || live.retry.is_some_and(|at| Instant::now() < at)
                    {
                        return None;
                    }
                    live.retry = Some(Instant::now() + Duration::from_secs(30));
                    Some((
                        slot.binding.id,
                        slot.binding.name.clone(),
                        live.config.clone(),
                    ))
                })
                .collect::<Vec<_>>()
        };
        for (id, name, config) in candidates {
            let _ = self.connect(Some(id), name, config).await;
        }
    }

    pub async fn health(&self, id: i64) -> Result<Value, McpError> {
        let (peer, registered) = {
            let slots = self.slots.read().await;
            let slot = slots.get(&id).ok_or_else(missing)?;
            let live = slot.live.as_ref().ok_or("服务未连接")?;
            (
                live.service.peer().clone(),
                live.tools
                    .values()
                    .map(|t| t.original_name.clone())
                    .collect::<std::collections::BTreeSet<_>>(),
            )
        };
        let clock = Instant::now();
        let list = tokio::time::timeout(Duration::from_secs(5), peer.list_all_tools())
            .await
            .map_err(|_| "健康检查超时")??;
        let current = list
            .into_iter()
            .map(|t| t.name.into_owned())
            .collect::<std::collections::BTreeSet<_>>();
        Ok(
            json!({"connected":true,"latency_ms":clock.elapsed().as_millis(),"count":current.len(),"changed":current!=registered}),
        )
    }

    pub async fn servers(&self) -> Vec<Value> {
        self.slots.read().await.values().map(|slot| {
            let binding = &slot.binding;
            let mut tools = Vec::new();
            let mut enabled = Vec::new();
            let mut unavailable = Vec::new();
            for (name, grant) in &binding.catalog {
                if grant.discovered {
                    tools.push(name);
                    if grant.enabled { enabled.push(name); }
                } else {
                    unavailable.push(name);
                }
            }
            json!({ "profile_key":binding.profile_key,"id": binding.id, "name": binding.name, "type": binding.transport, "revision": binding.revision,
                "max_concurrency":slot.live.as_ref().map(|s|s.config.max_concurrency),
                "active_calls":slot.live.as_ref().map(|s|s.config.max_concurrency-s.gate.available_permits()),
                "auto_reconnect":slot.live.as_ref().is_some_and(|s|s.config.auto_reconnect),
                "connected": slot.live.as_ref().is_some_and(McpServer::connected),
                "can_reconnect": slot.live.is_some(), "tools": tools, "enabled_tools": enabled, "unavailable_tools": unavailable })
        }).collect()
    }

    pub async fn set_grants(
        &self,
        id: i64,
        revision: i64,
        changes: BTreeMap<String, bool>,
    ) -> Result<bool, McpError> {
        let mut slots = self.slots.write().await;
        let binding = &mut slots.get_mut(&id).ok_or_else(missing)?.binding;
        if binding.revision != revision {
            return Ok(false);
        }
        if changes.is_empty() {
            return Ok(true);
        }
        let mut catalog = binding.catalog.clone();
        for (name, enabled) in changes {
            catalog
                .get_mut(&name)
                .ok_or_else(|| format!("服务没有工具 {name}"))?
                .enabled = enabled;
        }
        catalog.retain(|_, grant| grant.discovered || grant.enabled);
        if catalog == binding.catalog {
            return Ok(true);
        }
        let (_, revision, _) = block_in_place(|| {
            self.store.save_binding(
                self.agent_id,
                Some(id),
                &binding.name,
                &binding.transport,
                &catalog,
                None,
            )
        })?;
        binding.catalog = catalog;
        binding.revision = revision;
        Ok(true)
    }

    pub async fn disconnect(&self, id: i64) -> Result<(), McpError> {
        let _change = self.changes.lock().await;
        let previous = self
            .slots
            .write()
            .await
            .get_mut(&id)
            .ok_or_else(missing)?
            .live
            .take();
        if let Some(server) = previous {
            server.close().await;
        }
        Ok(())
    }

    pub async fn remove_server(&self, id: i64) -> Result<(), McpError> {
        let _change = self.changes.lock().await;
        let slot = {
            let mut slots = self.slots.write().await;
            if !block_in_place(|| self.store.remove_binding(self.agent_id, id))? {
                return Err(missing());
            }
            slots.remove(&id).ok_or_else(missing)?
        };
        if let Some(server) = slot.live {
            server.close().await;
        }
        Ok(())
    }

    pub async fn authorized(&self, issued: &McpTool) -> bool {
        let name = issued.name();
        self.slots.read().await.values().any(|slot| {
            slot.binding.catalog.get(name).is_some_and(|t| t.enabled)
                && slot
                    .live
                    .as_ref()
                    .filter(|s| s.connected())
                    .and_then(|s| s.tools.get(name))
                    .is_some_and(|current| std::ptr::eq(issued, current.as_ref()))
        })
    }

    /// 同时捕获授权和绑定。保留同名候选，交给宿主统一检查冲突，禁止静默覆盖。
    pub async fn with_authorized_tools<T>(
        &self,
        capture: impl FnOnce(Vec<Arc<McpTool>>) -> T,
    ) -> T {
        let slots = self.slots.read().await;
        let mut tools = Vec::new();
        for slot in slots.values() {
            if let Some(live) = slot.live.as_ref().filter(|s| s.connected()) {
                for (public, tool) in &live.tools {
                    if slot
                        .binding
                        .catalog
                        .get(public)
                        .is_some_and(|grant| grant.enabled)
                    {
                        tools.push(Arc::clone(tool));
                    }
                }
            }
        }
        capture(tools)
    }

    pub async fn shutdown(&self) {
        let slots = std::mem::take(&mut *self.slots.write().await);
        for slot in slots.into_values() {
            if let Some(server) = slot.live {
                server.close().await;
            }
        }
    }
}
