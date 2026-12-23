//! DogO 模型接入。凭据、连接、授权与并发名额留在宿主，通用协议由 dogo-ai 实现。
pub mod chatgpt;
mod cli;
mod grok;

use crate::config::{Gateway, ModelChoice, ModelConfig, Providers};
use crate::model::ModelRef;
use dogo_ai::{Completion, Model, ModelInput, http::Protocol};
use reqwest::Client;
use serde_json::Value;
use std::{error::Error, time::Duration};
use tokio::sync::{AcquireError, Semaphore, SemaphorePermit};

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
    local_cli: Option<Vec<ModelChoice>>,
    http: Client,
    pub grok: grok::Grok,
    pub(crate) catalog: std::sync::RwLock<Providers>,
    vision_models: Vec<String>,
    local_port: u16,
    local_http: Client,
    reasoning: std::sync::RwLock<crate::model::ReasoningCatalog>,
    slots: Semaphore, // 并发名额，限制同时进行的模型请求数
}

impl ModelClient {
    /// 管理接口只可查看脱敏后的连接信息，写入仍由 RunService 与回合入队互斥。
    pub fn providers(&self) -> Value {
        self.catalog.read().unwrap().view()
    }

    pub async fn new(
        config: ModelConfig,
        access: &crate::config::HostAccess,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            local_cli: if access.local() {
                Some(cli::choices().await)
            } else {
                None
            },
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(60))
                .build()?,
            grok: grok::Grok::new(config.catalog.directory.clone())?,
            catalog: std::sync::RwLock::new(config.catalog),
            vision_models: std::env::var("DOGO_VISION_MODELS")
                .unwrap_or_default()
                .split(',')
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty())
                .collect(),
            local_port: config.local_port,
            local_http: Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            reasoning: std::sync::RwLock::new(
                chatgpt::saved_models()
                    .map(|(_, capabilities)| capabilities)
                    .unwrap_or_default(),
            ),
            slots: Semaphore::new(config.max_concurrency),
        })
    }

    /// 仅在没有已配置模型时检查订阅。管理端可以先启动，再登录或添加模型。
    pub fn initial_model(&self, managed: bool) -> Result<String, Box<dyn Error>> {
        if let Some(first) = self.catalog.read().unwrap().active.choices.first() {
            return Ok(first.id.clone());
        }
        match chatgpt::saved_models() {
            Ok((models, _)) if !models.is_empty() => Ok(models[0].id.clone()),
            _ if managed => Ok("unconfigured".into()),
            Err(error) => Err(error),
            Ok(_) => Err("请配置至少一个模型或运行 --login-chatgpt".into()),
        }
    }

    pub fn choices(&self) -> (Vec<ModelChoice>, Option<&'static str>) {
        let mut models = self.catalog.read().unwrap().active.choices.clone();
        models.extend(self.grok.choices());
        if let Some(choices) = &self.local_cli {
            models.extend_from_slice(choices);
        }
        match chatgpt::saved_models() {
            Ok((subscription, capabilities)) => {
                *self.reasoning.write().unwrap() = capabilities;
                models.extend(subscription);
                (models, None)
            }
            Err(_) => {
                self.reasoning.write().unwrap().clear();
                (
                    models,
                    Some(
                        "ChatGPT 订阅配置读取失败，请检查本机订阅资料。其他已配置的模型仍可使用。",
                    ),
                )
            }
        }
    }

    pub fn capabilities(&self, id: &str) -> (Vec<&'static str>, &'static str) {
        self.reasoning
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .unwrap_or_else(|| ModelRef::parse(id).capabilities())
    }

    /// 自建网关和本地服务按完整引用声明，避免同名模型跨连接继承能力。
    pub(crate) fn supports_images(&self, id: &str) -> bool {
        match ModelRef::parse(id) {
            ModelRef::Cli(_) => false,
            ModelRef::ChatGpt(name) => chatgpt::supports_images(name),
            _ => self.vision_models.iter().any(|model| model == id),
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

    /// 只在推理期间持有全局并发名额，工具调用和子任务不占用名额。
    pub(crate) async fn request(&self) -> Result<ModelRequest<'_>, AcquireError> {
        Ok(ModelRequest {
            client: self,
            allow_fallback: true,
            _permit: self.slots.acquire().await?,
        })
    }
}

/// 已取得一个并发名额的请求对象，借用共享客户端来完成一次模型调用。
pub(crate) struct ModelRequest<'a> {
    client: &'a ModelClient,
    allow_fallback: bool,
    // 请求对象持有这份许可，直到对象释放时由 Tokio 归还名额。
    _permit: SemaphorePermit<'a>,
}

impl ModelRequest<'_> {
    /// 临时角色只获得指定模型的授权，故障重试不能切换到其他模型。
    pub(crate) fn pin_model(&mut self) {
        self.allow_fallback = false;
    }
}

impl Model for ModelRequest<'_> {
    async fn complete(&self, prompt: ModelInput<'_>) -> dogo_ai::Result<Completion> {
        let model = prompt.model;
        let fallback = match ModelRef::parse(model) {
            ModelRef::Gateway(rest) => rest.split_once('/').and_then(|(id, name)| {
                let book = self.client.catalog.read().unwrap();
                let alt = &book.managed.get(id)?.fallback;
                (!alt.is_empty() && name != alt).then(|| format!("gateway/{id}/{alt}"))
            }),
            _ => None,
        };
        let mut prompt = prompt;
        for retry in 0..=2 {
            if retry > 0 {
                tokio::time::sleep(Duration::from_millis(if retry == 1 { 300 } else { 900 })).await;
            }
            if retry == 2
                && self.allow_fallback
                && let Some(other) = &fallback
            {
                // 回退模型可能不支持主模型的推理档位。完整模型引用也决定能否回放推理。
                prompt.model = other;
                prompt.effort = "";
            }
            match self.infer(&prompt).await {
                Ok(mut reply) => {
                    reply.model = prompt.model.into();
                    reply.retries = retry;
                    return Ok(reply);
                }
                Err(e) => {
                    let retryable = e.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                        e.is_connect()
                            || e.status()
                                .is_some_and(|s| matches!(s.as_u16(), 429 | 502 | 503 | 504))
                    });
                    if retry == 2 || !retryable || prompt.partial.is_some_and(|p| p.has_output()) {
                        if matches!(ModelRef::parse(prompt.model), ModelRef::Omlx(_))
                            && e.downcast_ref::<reqwest::Error>()
                                .is_some_and(|err| err.is_connect())
                        {
                            return Err(format!("无法连接本机 oMLX，请检查服务和端口：{e}").into());
                        }
                        return Err(e);
                    }
                }
            }
        }
        unreachable!()
    }
}

impl ModelRequest<'_> {
    async fn infer(&self, prompt: &ModelInput<'_>) -> dogo_ai::Result<Completion> {
        let reference = prompt.model;
        let (gateway, model) = match ModelRef::parse(reference) {
            ModelRef::Cli(_) => {
                if self.client.local_cli.is_none() {
                    return Err("当前服务未启用本机 CLI".into());
                }
                return cli::infer(reference, &prompt.instructions, &prompt.input).await;
            }
            ModelRef::ChatGpt(name) => {
                return chatgpt::infer(&self.client.http, name, prompt).await;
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
                        return Protocol::Omlx.send(request, name, prompt).await;
                    }
                    (Some(gateway), name) => (gateway, name),
                }
            }
        };
        let request = self.client.gateway_request(&gateway);
        if gateway
            .url
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
        {
            return Protocol::ChatCompletions
                .send(request.timeout(Duration::from_secs(90)), model, prompt)
                .await;
        }
        Protocol::Responses.send(request, model, prompt).await
    }
}
