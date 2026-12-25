//! 预设只提供官方地址和模型发现。推理沿用普通网关的授权、重试和历史隔离。
use super::ModelClient;
use super::catalog;
use crate::config::{DiscoveredCapabilities, Provider};
use reqwest::{RequestBuilder, StatusCode, Url};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, collections::BTreeSet, path::Path, time::Duration};

const GO: &str = "https://opencode.ai/inference/go/openai/v1/chat/completions";
const GO_RESPONSES: &str = "https://opencode.ai/inference/go/openai/v1/responses";
const GO_CATALOG: &str = "https://opencode.ai/inference/go/v1/models";
const USER_AGENT: &str = concat!("DogO/", env!("CARGO_PKG_VERSION"));

#[derive(Serialize)]
pub(super) struct Preset {
    id: &'static str,
    title: &'static str,
    url: &'static str,
    hint: &'static str,
    catalog: &'static str,
    public: bool,
}

pub(super) const PRESETS: &[Preset] = &[
    Preset {
        id: "opencode-go",
        title: "OpenCode Go · Chat Completions",
        url: GO,
        catalog: GO_CATALOG,
        public: true,
        hint: "使用已开通 Go 的 OpenCode 工作区密钥。填写原始模型 ID，无需 opencode-go/ 前缀。",
    },
    Preset {
        id: "opencode-go-responses",
        title: "OpenCode Go · Responses",
        url: GO_RESPONSES,
        catalog: GO_CATALOG,
        public: true,
        hint: "使用同一份 Go 工作区密钥，适用于 Go 目录中的 GPT 等 Responses 模型。",
    },
    Preset {
        id: "openai",
        title: "OpenAI API · GPT",
        url: "https://api.openai.com/v1/responses",
        catalog: "https://api.openai.com/v1/models",
        public: false,
        hint: "使用 OpenAI Platform API Key，独立计费。ChatGPT 订阅请在「模型与订阅」登录。",
    },
    Preset {
        id: "deepseek",
        title: "DeepSeek",
        url: "https://api.deepseek.com/chat/completions",
        catalog: "https://api.deepseek.com/models",
        public: false,
        hint: "使用 DeepSeek 开放平台 API Key。",
    },
    Preset {
        id: "openrouter",
        title: "OpenRouter",
        url: "https://openrouter.ai/api/v1/chat/completions",
        catalog: "https://openrouter.ai/api/v1/models",
        public: true,
        hint: "使用 OpenRouter API Key。模型 ID 保留提供方前缀，例如 openai/gpt-5.4。",
    },
];

/// 仅向 Go 官方推理地址发送会话标识。跨轮、重试和重启保持一致，不发送目录或会话标题。
pub(super) fn identify(
    request: RequestBuilder,
    url: &Url,
    directory: &Path,
    chat: i64,
) -> RequestBuilder {
    if !matches!(url.as_str().trim_end_matches('/'), GO | GO_RESPONSES) {
        return request;
    }
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    digest.update(directory.as_os_str().as_encoded_bytes());
    digest.update(&chat.to_be_bytes());
    let id = uuid::Uuid::from_slice(&digest.finish().as_ref()[..16]).unwrap();
    request
        .header("User-Agent", USER_AGENT)
        .header("x-opencode-session", id.to_string())
}

impl ModelClient {
    /// 发现请求不执行推理，也不修改已保存连接。地址只从固定清单读取。
    /// 同时返回目录里声明的能力，调用方负责持久化。
    pub async fn discover_models(
        &self,
        input: Provider,
    ) -> Result<(Vec<String>, BTreeMap<String, DiscoveredCapabilities>), &'static str> {
        let preset = PRESETS
            .iter()
            .find(|p| p.url == input.url)
            .ok_or("自定义连接请手动填写模型 ID")?;
        let mut request = self
            .http
            .get(preset.catalog)
            .timeout(Duration::from_secs(12))
            .header("User-Agent", USER_AGENT);
        if !preset.public {
            let book = self.catalog.read().unwrap();
            let key = if input.api_key.is_empty() {
                let saved = book
                    .managed
                    .get(&input.name.to_ascii_lowercase())
                    .filter(|old| old.revision == input.revision && old.url == input.url)
                    .ok_or("请先填写此连接的 API Key")?;
                &saved.api_key
            } else {
                &input.api_key
            };
            request = request.bearer_auth(key.trim());
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| "连接模型目录失败，请检查网络或手动填写模型 ID")?;
        match response.status() {
            StatusCode::OK => (),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err("请检查 API Key 或模型列表读取权限");
            }
            StatusCode::TOO_MANY_REQUESTS => return Err("模型目录请求过于频繁，请稍后重试"),
            _ => return Err("无法读取模型目录，可手动填写模型 ID"),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "读取模型目录失败")? {
            if bytes.len() + chunk.len() > 8 * 1024 * 1024 {
                return Err("模型目录过大，请手动填写模型 ID");
            }
            bytes.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| "无法识别模型目录")?;
        model_ids(preset.id, &body)
    }
}

fn model_ids(
    provider: &str,
    body: &Value,
) -> Result<(Vec<String>, BTreeMap<String, DiscoveredCapabilities>), &'static str> {
    let items = body["data"].as_array().ok_or("无法识别模型目录")?;
    let ids: BTreeSet<_> = items
        .iter()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            if id.is_empty()
                || id.len() > 150
                || id
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == ',')
            {
                return None;
            }
            // Go 的模型共用目录，但不同模型支持的协议不同。只列入套餐内的工具模型。
            if matches!(provider, "opencode-go" | "opencode-go-responses") {
                let protocol = if provider == "opencode-go" {
                    "chat-completions"
                } else {
                    "responses"
                };
                if m["type"] != "chat"
                    || m["capabilities"]["tool_call"] == false
                    || !m["api"][protocol].is_object()
                    || !m["go"]["monthly_usage"].is_object()
                {
                    return None;
                }
            }
            if provider == "openai"
                && (!(id.starts_with("gpt-")
                    || id.starts_with("o1")
                    || id.starts_with("o3")
                    || id.starts_with("o4")
                    || id.starts_with("codex-"))
                    || [
                        "audio",
                        "realtime",
                        "transcribe",
                        "tts",
                        "image",
                        "search-preview",
                    ]
                    .iter()
                    .any(|kind| id.contains(kind)))
            {
                return None;
            }
            if provider == "openrouter"
                && m["supported_parameters"]
                    .as_array()
                    .is_some_and(|params| !params.iter().any(|v| v == "tools"))
            {
                return None;
            }
            Some(id.to_string())
        })
        .collect();
    if ids.is_empty() {
        return Err("没有找到可选对话模型，请手动填写模型 ID");
    }
    Ok((ids.into_iter().collect(), catalog::from_body(body)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn discovery_preserves_namespaces_and_skips_incompatible_models() {
        let items = json!({"data":[{"id":"openai/gpt-5.4"},{"id":"x","supported_parameters":["top_p"]},{"id":"openai/gpt-5.4"},{"id":"bad,id"}]});
        assert_eq!(
            model_ids("openrouter", &items).unwrap().0,
            ["openai/gpt-5.4"]
        );
        let go = |id: &str, api: &str| {
            json!({
                "id":id, "type":"chat", "api":{(api):{}}, "go":{"monthly_usage":{"go":15}}
            })
        };
        let mut blocked = go("no-tools", "chat-completions");
        blocked["capabilities"] = json!({"tool_call":false});
        let mut free = go("free", "chat-completions");
        free["go"]["monthly_usage"] = Value::Null;
        let items = json!({"data":[go("kimi-k3","chat-completions"), go("gpt-6-luna","responses"),
            go("other","messages"),blocked,free,{"id":"embedding","type":"embedding"}]});
        assert_eq!(model_ids("opencode-go", &items).unwrap().0, ["kimi-k3"]);
        assert_eq!(
            model_ids("opencode-go-responses", &items).unwrap().0,
            ["gpt-6-luna"]
        );
        let items = json!({"data":[{"id":"gpt-5.4"},{"id":"gpt-image-1"},{"id":"text-embedding-3-small"},{"id":"gpt-realtime"}]});
        assert_eq!(model_ids("openai", &items).unwrap().0, ["gpt-5.4"]);
        assert!(model_ids("deepseek", &json!({"error":"private"})).is_err());
    }

    #[test]
    fn go_session_is_stable_and_scoped_to_official_origin() {
        let client = reqwest::Client::new();
        let headers = |url: &str, chat| {
            identify(
                client.post(url),
                &url.parse().unwrap(),
                Path::new("private"),
                chat,
            )
            .build()
            .unwrap()
            .headers()
            .clone()
        };
        let first = headers(GO, 10);
        assert_eq!(first["user-agent"], USER_AGENT);
        assert_eq!(
            first["x-opencode-session"],
            headers(GO_RESPONSES, 10)["x-opencode-session"]
        );
        assert_ne!(
            first["x-opencode-session"],
            headers(GO, 11)["x-opencode-session"]
        );
        assert!(
            !headers(&GO.replace("opencode.ai", "opencode.ai.example.org"), 10)
                .contains_key("x-opencode-session")
        );
    }
}
