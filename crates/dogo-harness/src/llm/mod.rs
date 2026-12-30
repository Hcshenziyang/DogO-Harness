//! DogO 模型接入。凭据、连接、授权与并发名额留在宿主，通用协议由 dogo-ai 实现。
pub(crate) mod catalog;
pub mod chatgpt;
mod cli;
mod grok;
mod presets;
mod sources;
pub(crate) mod transport;

use crate::config::{
    DiscoveredCapabilities, Gateway, ModelChoice, ModelConfig, ModelSource, Providers, SourceModel,
    local_alias,
};
use crate::model::ModelRef;
use dogo_ai::{
    Completion, Model, ModelInput,
    http::{Exchange, Protocol},
};
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeSet;
use std::{error::Error, time::Duration};
use tokio::sync::{AcquireError, Semaphore, SemaphorePermit};

/// 读取模型目录时的提示。某个订阅资料不可读时仍返回其他来源的模型。
pub type ListWarning = Option<&'static str>;

/// 对外只暴露限流原因，运行服务不需要知道当前客户端使用的 HTTP 库。
pub(crate) fn rate_limited(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::status)
        == Some(reqwest::StatusCode::TOO_MANY_REQUESTS)
}

/// 模型协议的差异在计算上下文大小之前生效。
pub(crate) fn adapt_tools(model: &str, instructions: &mut String, definitions: &mut Vec<Value>) {
    let driver = ModelRef::parse(model);
    if !driver.supports_tools() {
        definitions.clear();
    }
    // oMLX 部分模板在有工具、无系统指令时会直接返回结束帧。
    if matches!(driver, ModelRef::Omlx(_))
        && instructions.trim().is_empty()
        && !definitions.is_empty()
    {
        instructions.push_str("你可以按需调用工具，必须等待工具返回后再回答。");
    }
}

/// 所有会话共用的模型客户端，负责复用 HTTP 连接并限制同时进行的模型请求数。
pub struct ModelClient {
    /// 只在桌面服务启动时发现一次，不在入队和模型选择的同步路径中启动子进程。
    /// 重新扫描由设置面板显式触发。None 表示当前部署未开放本机 CLI。
    local_cli: Option<std::sync::RwLock<Vec<ModelChoice>>>,
    http: Client,
    pub grok: grok::Grok,
    pub(crate) catalog: std::sync::RwLock<Providers>,
    /// 目录声明支持视觉输入的模型 ID。启动时取环境变量和连接目录的并集，刷新目录后重建。
    env_vision: Vec<String>,
    vision_models: std::sync::RwLock<BTreeSet<String>>,
    local_port: u16,
    local_http: Client,
    reasoning: std::sync::RwLock<crate::model::ReasoningCatalog>,
    upstream_reasoning:
        std::sync::RwLock<std::collections::BTreeMap<String, DiscoveredCapabilities>>,
    capability_rules: std::sync::RwLock<crate::config::model_capabilities::ModelCapabilities>,
    slots: Semaphore, // 并发名额，限制同时进行的模型请求数
    // 普通请求最多让一位排入共享许可队列。交互式调度可直接进入，避免排在整批执行者后面。
    admission: tokio::sync::Mutex<()>,
}

impl ModelClient {
    /// 管理接口只可查看脱敏后的连接信息，写入仍由 RunService 与回合入队互斥。
    pub fn providers(&self) -> Value {
        let mut view = self.catalog.read().unwrap().view();
        view["presets"] = serde_json::json!(presets::PRESETS);
        view
    }

    pub async fn new(
        config: ModelConfig,
        access: &crate::config::HostAccess,
    ) -> Result<Self, Box<dyn Error>> {
        let env_vision: Vec<String> = std::env::var("DOGO_VISION_MODELS")
            .unwrap_or_default()
            .split(',')
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
            .collect();
        let stored = config.catalog.capabilities.clone();
        let client = Self {
            local_cli: if access.local() {
                Some(std::sync::RwLock::new(cli::choices().await))
            } else {
                None
            },
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                // 流式推理由协议层按有效增量续期，不能在客户端设置整次请求的上限。
                .connect_timeout(Duration::from_secs(15))
                .build()?,
            grok: grok::Grok::new(config.catalog.directory.clone())?,
            catalog: std::sync::RwLock::new(config.catalog),
            env_vision,
            vision_models: std::sync::RwLock::new(BTreeSet::new()),
            local_port: config.local_port,
            local_http: Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            reasoning: std::sync::RwLock::new(std::collections::HashMap::new()),
            upstream_reasoning: std::sync::RwLock::new(Default::default()),
            capability_rules: std::sync::RwLock::new(
                crate::config::model_capabilities::ModelCapabilities::load()?,
            ),
            slots: Semaphore::new(config.max_concurrency),
            admission: tokio::sync::Mutex::new(()),
        };
        client.refresh_capabilities(&stored);
        Ok(client)
    }

    /// 用目录声明的能力重建视觉与思考档位清单。订阅资料仍是思考档位的另一来源。
    pub(crate) fn refresh_capabilities(
        &self,
        caps: &std::collections::BTreeMap<String, DiscoveredCapabilities>,
    ) {
        let mut vision: BTreeSet<String> = self.env_vision.iter().cloned().collect();
        let reasoning = chatgpt::saved_models()
            .map(|(_, capabilities)| capabilities)
            .unwrap_or_default();
        for (id, cap) in caps {
            if cap.images {
                vision.insert(id.clone());
            }
        }
        *self.vision_models.write().unwrap() = vision;
        *self.reasoning.write().unwrap() = reasoning;
        *self.upstream_reasoning.write().unwrap() = caps.clone();
    }

    /// 仅在没有已配置模型时检查订阅。管理端可以先启动，再登录或添加模型。
    pub fn initial_model(&self, managed: bool) -> Result<String, Box<dyn Error>> {
        // 只能选中已披露的模型，避免启动后立刻落入不可用的设置。
        if let Some(first) = self.choices().0.into_iter().next() {
            return Ok(first.id);
        }
        match chatgpt::saved_models() {
            _ if managed => Ok("unconfigured".into()),
            Err(error) => Err(error),
            Ok(_) => Err("请配置至少一个模型或运行 --login-chatgpt".into()),
        }
    }

    /// 来源全部候选模型，不受披露范围限制。设置面板和选择器都从这里取数据。
    fn all_choices(&self) -> (Vec<ModelChoice>, Option<&'static str>) {
        let mut models = self.catalog.read().unwrap().active.choices.clone();
        models.extend(self.grok.choices());
        if let Some(choices) = &self.local_cli {
            models.extend(choices.read().unwrap().iter().cloned());
        }
        match chatgpt::saved_models() {
            Ok((subscription, capabilities)) => {
                // 只替换订阅自己的档位，保留各连接目录发现的能力。
                let mut reasoning = self.reasoning.write().unwrap();
                reasoning.retain(|id, _| !id.starts_with("chatgpt/"));
                reasoning.extend(capabilities);
                drop(reasoning);
                models.extend(subscription);
                (models, None)
            }
            Err(_) => {
                self.reasoning
                    .write()
                    .unwrap()
                    .retain(|id, _| !id.starts_with("chatgpt/"));
                (
                    models,
                    Some(
                        "ChatGPT 订阅配置读取失败，请检查本机订阅资料。其他已配置的模型仍可使用。",
                    ),
                )
            }
        }
    }

    /// 选择器可用的模型。隐藏的模型仍留在连接配置中，已保存的助手可以继续使用。
    pub fn choices(&self) -> (Vec<ModelChoice>, ListWarning) {
        let (models, warning) = self.all_choices();
        let book = self.catalog.read().unwrap();
        let models = models
            .into_iter()
            .filter(|m| !book.exposures.hidden(&m.source_id, &m.id))
            .collect();
        (models, warning)
    }

    /// 设置面板按来源列出的订阅、本机服务和 API 连接，以及各自披露的模型。
    pub fn sources(&self) -> (Vec<ModelSource>, ListWarning) {
        let (choices, warning) = self.all_choices();
        let book = self.catalog.read().unwrap();
        let mut sources: Vec<ModelSource> = Vec::new();
        for choice in choices {
            let index = match sources.iter().position(|s| s.id == choice.source_id) {
                Some(index) => index,
                None => {
                    sources.push(sources::blank(&choice.source_id, &choice.source));
                    sources.len() - 1
                }
            };
            let exposed = !book.exposures.hidden(&choice.source_id, &choice.id);
            sources[index].models.push(SourceModel {
                id: choice.id,
                name: choice.name,
                exposed,
            });
        }
        // 尚未连接的订阅、本机服务和命令行助手也保留入口，登录或扫描后再出现模型。
        for id in ["chatgpt", "grok", "omlx"] {
            if !sources.iter().any(|s| s.id == id) {
                sources.push(sources::blank(id, sources::source_name(id)));
            }
        }
        for info in cli::sources() {
            if !sources.iter().any(|s| s.id == info.id) {
                sources.push(sources::blank(&info.id, &info.name));
            }
        }
        sources.sort_by_key(|s| sources::rank(&s.id));
        for source in &mut sources {
            let exposed = source.models.iter().filter(|m| m.exposed).count();
            source.state = match (source.models.is_empty(), exposed) {
                (true, _) => "off",
                (false, 0) => "idle",
                _ => "loaded",
            };
            source.detail = self.source_detail(&source.id, &source.models, warning);
        }
        (sources, warning)
    }

    fn source_detail(&self, id: &str, models: &[SourceModel], warning: ListWarning) -> String {
        let connected = !models.is_empty();
        match id {
            "chatgpt" if connected => "OpenAI 官方授权，读取订阅可用模型。".into(),
            "chatgpt" if warning.is_some() => "订阅资料读取失败，请重新登录。".into(),
            "chatgpt" => "尚未登录 ChatGPT 订阅。".into(),
            "grok" if connected => "xAI 设备登录，API 使用可能单独计费。".into(),
            "grok" => "尚未完成 xAI 设备登录。".into(),
            "omlx" if connected => format!("本机 oMLX 127.0.0.1:{}。", self.local_port),
            "omlx" => format!("未配置本机模型，可扫描 127.0.0.1:{}。", self.local_port),
            "gateway" => "来自 .env 的默认网关。".into(),
            id if id.starts_with("gateway:") => "全局模型中的 API 连接。".into(),
            id if id.starts_with("cli:") => "本机命令行助手只接收文本，无工具与思考档位。".into(),
            _ => "本机命令行助手，只接收文本。".into(),
        }
    }

    /// 设置面板渲染命令行助手来源所需的元数据。
    pub fn cli_sources(&self) -> Value {
        serde_json::json!(cli::sources())
    }

    /// 重新扫描本机 CLI 的路径与模型列表。返回发现的模型数。
    pub async fn rescan_cli(&self) -> Result<usize, String> {
        let found = cli::choices().await;
        let count = found.len();
        match &self.local_cli {
            Some(choices) => {
                *choices.write().unwrap() = found;
                Ok(count)
            }
            None => Err("当前部署未开放本机命令行助手".into()),
        }
    }

    /// 保存某个来源披露到选择器的模型。本机新增的模型必须由 oMLX 当前提供。
    pub async fn expose(&self, source: &str, exposed: &[String]) -> Result<(), String> {
        // 订阅和本机 CLI 不在连接目录里，可选模型由完整的来源列表给出。
        let available: Vec<String> = self
            .all_choices()
            .0
            .into_iter()
            .filter(|m| m.source_id == source)
            .map(|m| m.id)
            .collect();
        if source == "omlx" && exposed.iter().any(|id| !available.contains(id)) {
            let local = self.scan_local().await.map_err(str::to_owned)?;
            let unknown = exposed.iter().find(|id| {
                !available.contains(id)
                    && !id
                        .strip_prefix("omlx/")
                        .is_some_and(|alias| local.iter().any(|m| m == alias))
            });
            if let Some(id) = unknown {
                return Err(format!("{id} 不在本机 oMLX 当前提供的模型列表中"));
            }
        }
        self.catalog
            .write()
            .unwrap()
            .expose(source, exposed, &available)
    }

    /// 读取本机 oMLX 当前加载的模型目录，不发起推理。
    pub async fn scan_local(&self) -> Result<Vec<String>, &'static str> {
        let port = self.local_port;
        let mut response = self
            .local_http
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|_| "无法连接本机 oMLX，请确认服务已启动")?;
        if !response.status().is_success() {
            return Err("本机 oMLX 未返回模型列表");
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "读取本机模型列表失败")?
        {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err("本机模型列表过大");
            }
            bytes.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| "无法识别本机模型列表")?;
        let models = body["data"].as_array().ok_or("无法识别本机模型列表")?;
        let mut ids: Vec<String> = models
            .iter()
            .filter_map(|m| m["id"].as_str())
            .filter(|id| local_alias(id).is_some())
            .take(256)
            .map(str::to_owned)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    pub fn capability_config(&self) -> Value {
        self.capability_rules.read().unwrap().view()
    }

    pub fn capability_config_editor(&self) -> Result<Value, String> {
        self.capability_rules.read().unwrap().editor()
    }

    pub(super) fn save_capability_config(
        &self,
        content: &str,
        original: Option<&str>,
    ) -> Result<Value, String> {
        self.capability_rules
            .write()
            .unwrap()
            .save(content, original)
    }

    pub fn reload_capability_config(&self) -> Result<Value, String> {
        self.capability_rules.write().unwrap().reload()
    }

    pub fn capabilities(&self, id: &str) -> crate::model::ReasoningCapabilities {
        let fallback = self
            .capability_rules
            .read()
            .unwrap()
            .reasoning(ModelRef::parse(id));
        let local_default = fallback
            .as_ref()
            .map(|(_, default)| default.as_str())
            .unwrap_or_default();
        let choose_default = |levels: Vec<String>, upstream: &str| {
            let default = [upstream, local_default]
                .into_iter()
                .find(|value| !value.is_empty() && levels.iter().any(|level| level == *value))
                .unwrap_or_default()
                .to_owned();
            (levels, default)
        };
        if let Some((levels, default)) = self.reasoning.read().unwrap().get(id) {
            return choose_default(levels.clone(), default);
        }
        let caps = self.upstream_reasoning.read().unwrap();
        if let Some(cap) = caps.get(id) {
            let levels = cap
                .efforts
                .clone()
                .or_else(|| fallback.as_ref().map(|(levels, _)| levels.clone()))
                .unwrap_or_else(|| {
                    if cap.reasoning_supported {
                        ["low", "medium", "high"].map(str::to_owned).into()
                    } else {
                        Vec::new()
                    }
                });
            return choose_default(levels, &cap.default_effort);
        }
        fallback.unwrap_or_default()
    }

    /// 自建网关和本地服务按完整引用声明，避免同名模型跨连接继承能力。
    pub(crate) fn supports_images(&self, id: &str) -> bool {
        match ModelRef::parse(id) {
            ModelRef::Cli(_) => false,
            ModelRef::ChatGpt(name) => chatgpt::supports_images(name),
            _ => self.vision_models.read().unwrap().contains(id),
        }
    }

    pub(crate) fn history_scope(&self, model: &str, workspace: Option<i64>) -> String {
        let destination = match ModelRef::parse(model) {
            ModelRef::Omlx(_) => self.local_port.to_string(),
            ModelRef::Grok(_) => "https://api.x.ai/v1/responses".into(),
            ModelRef::ChatGpt(_) => "chatgpt".into(),
            _ => self
                .catalog
                .read()
                .unwrap()
                .active
                .remote(model)
                .map(|(gateway, _)| gateway.url.to_string())
                .unwrap_or_default(),
        };
        let data = serde_json::json!([model, destination, workspace]).to_string();
        let hash = ring::digest::digest(&ring::digest::SHA256, data.as_bytes());
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(hash.as_ref())
    }
    fn gateway_request(&self, gateway: &Gateway) -> reqwest::RequestBuilder {
        self.http
            .post(gateway.url.clone())
            .bearer_auth(&gateway.api_key)
    }

    pub(crate) fn available_slots(&self) -> usize {
        self.slots.available_permits()
    }

    /// 只在推理期间持有全局并发名额，工具调用和子任务不占用名额。
    pub(crate) async fn request(
        &self,
        conversation_id: i64,
    ) -> Result<ModelRequest<'_>, AcquireError> {
        let _head = self.admission.lock().await;
        self.interactive_request(conversation_id).await
    }

    /// 不增加并发上限，也不抢占已经开始的请求。
    pub(crate) async fn interactive_request(
        &self,
        conversation_id: i64,
    ) -> Result<ModelRequest<'_>, AcquireError> {
        Ok(ModelRequest {
            client: self,
            conversation_id,
            on_attempt_error: None,
            _permit: self.slots.acquire().await?,
        })
    }
}

/// 已取得一个并发名额的请求对象，借用共享客户端来完成一次模型调用。
pub(crate) struct ModelRequest<'a> {
    client: &'a ModelClient,
    conversation_id: i64,
    on_attempt_error: Option<Box<dyn Fn(Value) + Send + Sync + 'a>>,
    // 请求对象持有这份许可，直到对象释放时由 Tokio 归还名额。
    _permit: SemaphorePermit<'a>,
}

impl<'a> ModelRequest<'a> {
    /// 由宿主决定日志的归属，连接层无需依赖 SQLite。
    pub(crate) fn on_attempt_error(&mut self, log: impl Fn(Value) + Send + Sync + 'a) {
        self.on_attempt_error = Some(Box::new(log));
    }
}

impl Model for ModelRequest<'_> {
    async fn complete(&self, prompt: ModelInput<'_>) -> dogo_ai::Result<Completion> {
        // 传输层只能重试同一请求，切换模型必须另起一次调度决定和独立记账。
        for retry in 0..=2 {
            if retry > 0 {
                tokio::time::sleep(Duration::from_millis(if retry == 1 { 300 } else { 900 })).await;
            }
            let start = tokio::time::Instant::now();
            let mut trace = Exchange::default();
            match self.infer(&prompt, &mut trace).await {
                Ok(mut reply) => {
                    reply.model = prompt.model.into();
                    reply.retries = retry;
                    return Ok(reply);
                }
                Err(mut e) => {
                    if let Some(failure) = e.downcast_mut::<dogo_ai::ResponseFailure>()
                        && let Some(usage) = &mut failure.usage
                    {
                        usage.model = prompt.model.into();
                        usage.retries = retry;
                    }
                    let partial = prompt.partial.is_some_and(|p| p.has_output());
                    let local = matches!(ModelRef::parse(prompt.model), ModelRef::Omlx(_));
                    let connect = e
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(|err| err.is_connect());
                    let failure = transport::classify(&e, &trace);
                    let retrying = retry < 2
                        && !partial
                        && (!local || connect)
                        && failure.as_ref().is_some_and(|f| f.retryable);
                    if let Some(log) = &self.on_attempt_error {
                        log(serde_json::json!({
                            "attempt": retry + 1,
                            "model": prompt.model,
                            "elapsed_ms": start.elapsed().as_millis() as u64,
                            "transport": trace.diagnostics(),
                            "cause": failure.as_ref().map(|f| f.cause.as_str())
                                .unwrap_or("非传输错误，详见执行结果"),
                            "partial": partial,
                            "retrying": retrying,
                        }));
                    }
                    if !retrying {
                        let Some(mut failure) = failure else {
                            return Err(e);
                        };
                        failure.partial = partial;
                        failure.retries = retry;
                        if local {
                            return if connect {
                                Err(format!("无法连接本机 oMLX，请检查服务和端口：{failure}")
                                    .into())
                            } else {
                                Err(e)
                            };
                        }
                        return Err(Box::new(failure));
                    }
                }
            }
        }
        unreachable!()
    }
}

impl ModelRequest<'_> {
    async fn infer(
        &self,
        prompt: &ModelInput<'_>,
        trace: &mut Exchange,
    ) -> dogo_ai::Result<Completion> {
        let reference = prompt.model;
        let (gateway, model) = match ModelRef::parse(reference) {
            ModelRef::Cli(_) => {
                if self.client.local_cli.is_none() {
                    return Err("当前服务未启用本机 CLI".into());
                }
                return cli::infer(reference, &prompt.instructions, &prompt.input).await;
            }
            ModelRef::ChatGpt(name) => {
                return chatgpt::infer(&self.client.http, name, prompt, trace).await;
            }
            ModelRef::Grok(name) => (self.client.grok.gateway(name).await?, name),
            route => {
                // 只复制本次选中的网关。连接表的读锁不能跨越上游请求。
                let selected = {
                    let catalog = self.client.catalog.read().unwrap();
                    let book = &catalog.active;
                    if !book.choices.iter().any(|m| m.id == reference) {
                        return Err("所选模型已从全局配置移除，请在助手设置中重新选择模型".into());
                    }
                    if let ModelRef::Omlx(name) = route {
                        (None, name)
                    } else {
                        let (gateway, name) = book.remote(reference)?;
                        (Some(gateway.clone()), name)
                    }
                };
                match selected {
                    (None, name) => {
                        let port = self.client.local_port;
                        let request = self
                            .client
                            .local_http
                            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"));
                        return Protocol::Omlx
                            .send_traced(request, name, prompt, trace)
                            .await;
                    }
                    (Some(gateway), name) => (gateway, name),
                }
            }
        };
        let request = presets::identify(
            self.client.gateway_request(&gateway),
            &gateway.url,
            &self.client.catalog.read().unwrap().directory,
            self.conversation_id,
        );
        if gateway
            .url
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
        {
            return Protocol::ChatCompletions
                .send_traced(request, model, prompt, trace)
                .await;
        }
        Protocol::Responses
            .send_traced(request, model, prompt, trace)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Catalog, HostAccess, test_gateway};
    use axum::{Json, Router, http::StatusCode, routing::post};
    use serde_json::json;
    use std::{
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[tokio::test]
    async fn incomplete_after_transport_retry_keeps_billing_route_and_stops() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let app = Router::new().route("/responses", post(move || {
            let attempt = counter.fetch_add(1, Ordering::Relaxed);
            async move {
                if attempt == 0 {
                    return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                }
                (StatusCode::OK, Json(json!({
                    "status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"},
                    "usage":{"total_tokens":9000}, "output":[{"type":"function_call","name":"ignored"}]
                })))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model = "gateway/fixture/upstream";
        let catalog = Catalog {
            choices: vec![ModelChoice {
                id: model.into(),
                name: "upstream".into(),
                label: "test".into(),
                source_id: "gateway:fixture".into(),
                source: "fixture".into(),
            }],
            gateways: [("fixture".into(), test_gateway(&url))].into(),
        };
        let mut client = ModelClient::new(
            ModelConfig {
                catalog: Providers::load(catalog, Path::new(":memory:")).unwrap(),
                local_port: 1,
                max_concurrency: 1,
            },
            &HostAccess::Standard,
        )
        .await
        .unwrap();
        client.http = Client::builder().no_proxy().build().unwrap();
        let error = client
            .request(1)
            .await
            .unwrap()
            .complete(ModelInput {
                model,
                ..Default::default()
            })
            .await
            .unwrap_err();
        server.abort();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        let usage = dogo_ai::ResponseFailure::completion(&error).unwrap();
        assert!(usage.items.is_empty());
        assert_eq!(usage.model, model);
        assert_eq!(usage.retries, 1);
        assert_eq!(usage.meter(0, None)["tokens"], 9000);
    }
}
