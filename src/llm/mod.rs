mod chat;
pub(crate) mod chatgpt;
mod cli;
mod grok;
mod responses;
mod usage;
pub(crate) use usage::Completion;

/// 这两种响应都没有发出本步的工具调用。网络错误或工具结果未知不属于此类。
#[derive(Debug)]
pub(crate) enum IncompleteReply {
    Truncated,
    Empty,
}

impl std::fmt::Display for IncompleteReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Truncated => "模型响应未完成：length",
            Self::Empty => "模型没有返回正文或工具调用",
        })
    }
}

impl std::error::Error for IncompleteReply {}

use crate::{
    config::{Gateway, ModelChoice, ModelConfig, Providers},
    conversation::Message,
};
use reqwest::Client;
use serde::Deserialize;
use serde_json::Value;
use std::{error::Error, time::Duration};
use tokio::sync::{AcquireError, Semaphore, SemaphorePermit};

// ******************************** 模型客户端 ********************************

/// 所有会话共用的模型客户端，负责复用 HTTP 连接并限制同时进行的模型请求数。
pub(crate) struct ModelClient {
    http: Client,
    pub(crate) grok: grok::Grok,
    pub(crate) catalog: std::sync::RwLock<Providers>,
    local_port: u16,
    local_http: Client,
    slots: Semaphore, // 并发名额，限制同时进行的模型请求数
}

impl ModelClient {
    pub(crate) fn new(config: ModelConfig) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            http: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(60))
                .build()?,
            grok: grok::Grok::new(config.catalog.directory.clone())?,
            catalog: std::sync::RwLock::new(config.catalog),
            local_port: config.local_port,
            local_http: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            slots: Semaphore::new(config.max_concurrency),
        })
    }

    pub(crate) fn choices(&self) -> (Vec<ModelChoice>, Option<&'static str>) {
        let mut models = self.catalog.read().unwrap().active.choices.clone();
        models.extend(self.grok.choices());
        models.extend(cli::choices());
        match chatgpt::saved_models() {
            Ok(subscription) => {
                models.extend(subscription);
                (models, None)
            }
            Err(_) => (
                models,
                Some("ChatGPT 订阅配置读取失败，请检查本机订阅资料。其他已配置的模型仍可使用。"),
            ),
        }
    }
    pub(crate) fn history_scope(&self, model: &str, workspace: Option<i64>) -> String {
        let destination = if model.starts_with("omlx/") {
            self.local_port.to_string()
        } else if model.starts_with("grok/") {
            "https://api.x.ai/v1/responses".into()
        } else if model.starts_with("chatgpt/") {
            "chatgpt".into()
        } else {
            self.catalog
                .read()
                .unwrap()
                .active
                .remote(model)
                .map(|(gateway, _)| gateway.url.to_string())
                .unwrap_or_default()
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

    /// 获取一个请求对象，使用完后会自动释放名额。
    /// 名额用满时在这里等待，拿到名额后由 [`ModelRequest::ask_llm`] 发送请求。
    pub(crate) async fn request(&self) -> Result<ModelRequest<'_>, AcquireError> {
        Ok(ModelRequest {
            client: self,
            allow_fallback: true,
            _permit: self.slots.acquire().await?,
        })
    }
}

// ********************************* 模型请求 *********************************

/// 已取得一个并发名额的请求对象，借用共享客户端来完成一次模型调用。
pub(crate) struct ModelRequest<'a> {
    client: &'a ModelClient,
    allow_fallback: bool,
    // 请求对象持有这份许可，直到对象释放时由 Tokio 归还名额。
    _permit: SemaphorePermit<'a>,
}

impl ModelRequest<'_> {
    /// A role authorizes one model. Retries may use that model only.
    pub(crate) fn pin_model(&mut self) {
        self.allow_fallback = false;
    }

    /// 将对话历史和本次可用的工具定义发给模型，返回输出项供 Agent Loop 处理。
    /// 一次请求消耗一个名额，读取完响应或发生错误后即释放。
    pub(crate) async fn ask_llm(
        self,
        model: &str,
        instructions: &str,
        input: &[Message],
        effort: &str,
        tools: &Value,
        partial: Option<&std::sync::Mutex<String>>,
    ) -> Result<Completion, Box<dyn Error>> {
        let fallback = model
            .strip_prefix("gateway/")
            .and_then(|s| s.split_once('/'))
            .and_then(|(id, name)| {
                let book = self.client.catalog.read().unwrap();
                let alt = &book.managed.get(id)?.fallback;
                (!alt.is_empty() && name != alt).then(|| format!("gateway/{id}/{alt}"))
            });
        let mut selected = model;
        for retry in 0..=2 {
            if retry > 0 {
                tokio::time::sleep(Duration::from_millis(if retry == 1 { 300 } else { 900 })).await;
            }
            if retry == 2
                && self.allow_fallback
                && let Some(other) = &fallback
            {
                selected = other;
            }
            let response = self
                .infer(
                    selected,
                    instructions,
                    input,
                    if selected == model { effort } else { "" },
                    tools,
                    partial,
                )
                .await;
            match response {
                Ok(mut reply) => {
                    reply.model = selected.into();
                    reply.retries = retry;
                    return Ok(reply);
                }
                Err(e) => {
                    let retryable = e.downcast_ref::<reqwest::Error>().is_some_and(|e| {
                        e.is_connect()
                            || e.status()
                                .is_some_and(|s| matches!(s.as_u16(), 429 | 502 | 503 | 504))
                    });
                    if retry == 2
                        || !retryable
                        || partial.is_some_and(|p| !p.lock().unwrap().is_empty())
                    {
                        return Err(e);
                    }
                }
            }
        }
        unreachable!()
    }

    async fn infer(
        &self,
        model: &str,
        instructions: &str,
        input: &[Message],
        effort: &str,
        tool_definitions: &Value,
        partial: Option<&std::sync::Mutex<String>>,
    ) -> Result<Completion, Box<dyn Error>> {
        if model.starts_with("cli/") {
            return cli::infer(model, instructions, input).await;
        }
        if let Some(upstream) = model.strip_prefix("chatgpt/") {
            return chatgpt::infer(
                &self.client.http,
                upstream,
                effort,
                instructions,
                input,
                tool_definitions,
                partial,
            )
            .await;
        }
        let book = self.client.catalog.read().unwrap().clone();
        if !model.starts_with("grok/") && !book.active.choices.iter().any(|m| m.id == model) {
            return Err("所选模型已从全局配置移除，请在助手设置中重新选择模型".into());
        }
        if let Some(upstream) = model.strip_prefix("omlx/") {
            return self
                .chat(
                    upstream,
                    None,
                    effort,
                    model,
                    instructions,
                    input,
                    tool_definitions,
                    partial,
                )
                .await;
        }
        let reference = model;
        let subscription;
        let (gateway, model) = if let Some(name) = model.strip_prefix("grok/") {
            subscription = self.client.grok.gateway(name).await?;
            (&subscription, name)
        } else {
            book.active.remote(model)?
        };
        if gateway
            .url
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
        {
            return self
                .chat(
                    model,
                    Some(gateway),
                    effort,
                    reference,
                    instructions,
                    input,
                    tool_definitions,
                    partial,
                )
                .await;
        }
        let mut body = serde_json::json!({
            "model": model,
            "input": input,
            "stream": true,
            // 客户端每次回传完整历史，由本地 SQLite 保存会话。
            "store": false,
            "tools": tool_definitions,
            "parallel_tool_calls": true
        });

        for item in body["input"].as_array_mut().unwrap() {
            if let Some(fields) = item.as_object_mut() {
                fields.remove("dogo_reasoning");
            }
        }
        if !effort.is_empty() {
            body["reasoning"] = serde_json::json!({"effort":if effort=="off"{"none"}else{effort}});
        }
        if !instructions.is_empty() {
            body["instructions"] = Value::String(instructions.to_owned());
        }
        let response = self
            .client
            .gateway_request(gateway)
            .json(&body)
            .send()
            .await?
            .error_for_status()?;
        if response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"))
        {
            return responses::stream(response, partial).await;
        }
        let response: ModelResponse = response.json().await?;

        if let Some(error) = response.error {
            return Err(format!(
                "模型请求失败：{}",
                error["message"].as_str().unwrap_or("未知错误")
            )
            .into());
        }
        if let Some(status) = response.status
            && status != "completed"
        {
            let reason = response
                .incomplete_details
                .as_ref()
                .and_then(|details| details["reason"].as_str());
            return Err(format!("模型响应未完成：{}", reason.unwrap_or(&status)).into());
        }
        Ok(Completion::new(response.output, &response.usage))
    }
}

// ********************************* 模型响应 *********************************

/// 从 Responses API 的 JSON 回包中读取生成状态、错误和模型输出。
#[derive(Deserialize)]
struct ModelResponse {
    #[serde(default)]
    usage: Value,
    status: Option<String>,
    error: Option<Value>,
    /// 生成未完成时的详细原因，例如达到输出长度上限。
    incomplete_details: Option<Value>,
    /// 助手消息、工具调用等输出项。回包省略此字段时按空列表处理。
    #[serde(default)]
    output: Vec<Message>,
}
