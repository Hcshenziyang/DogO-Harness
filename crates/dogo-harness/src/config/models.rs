use crate::model::ModelRef;
use serde::Serialize;
use std::{collections::BTreeMap, env, error::Error};

use super::{Gateway, setting};

/// `.env` 默认网关与 `LLM_PROVIDERS` 之外的来源名称。
pub const DEFAULT_SOURCE: &str = "默认网关";
pub const LOCAL_SOURCE: &str = "oMLX 本地";
pub const CHATGPT_SOURCE: &str = "ChatGPT 订阅";
pub const GROK_SOURCE: &str = "xAI OAuth";

/// 来源类型决定设置面板的图标和能否勾选披露模型。
pub fn source_kind(id: &str) -> &'static str {
    match id {
        "chatgpt" | "grok" => "subscription",
        "omlx" => "local",
        id if id.starts_with("cli:") => "cli",
        _ => "gateway",
    }
}

/// 一个可选模型。`label` 保留「模型名 · 来源」的完整展示，其余字段供来源分组和选择器使用。
#[derive(Clone, Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
    pub name: String,
    pub source: String,
    pub source_id: String,
}

/// 来源中可勾选披露的模型。
#[derive(Clone, Serialize)]
pub struct SourceModel {
    pub id: String,
    pub name: String,
    pub exposed: bool,
}

/// 调用方看到的一个订阅、本机服务或 API 连接。
#[derive(Clone, Serialize)]
pub struct ModelSource {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    /// loaded：已披露模型；idle：已连接但没有披露模型；off：未连接或未配置。
    pub state: &'static str,
    pub detail: String,
    pub editable: bool,
    pub models: Vec<SourceModel>,
}

#[derive(Clone)]
pub(crate) struct Catalog {
    pub choices: Vec<ModelChoice>,
    pub gateways: BTreeMap<String, Gateway>,
}

impl Catalog {
    pub fn load(local: Option<&str>) -> Result<Self, Box<dyn Error>> {
        let mut catalog = Self {
            choices: vec![],
            gateways: BTreeMap::new(),
        };
        match (setting("LLM_API_URL"), setting("LLM_MODEL")) {
            (Some(url), Some(model)) => {
                let gateway = Gateway::load(url, "LLM_API_KEY")?;
                catalog.gateways.insert(String::new(), gateway);
                for model in std::iter::once(model).chain(list("LLM_MODELS")) {
                    catalog.add_default(&model)?;
                }
            }
            (None, None) => {}
            _ => return Err("请同时配置 LLM_API_URL 和 LLM_MODEL".into()),
        }
        for provider in list("LLM_PROVIDERS") {
            if !provider
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err("LLM_PROVIDERS 中的名称只接受英文、数字和下划线".into());
            }
            let prefix = format!("LLM_{}", provider.to_ascii_uppercase());
            let id = provider.to_ascii_lowercase();
            let url = setting(&format!("{prefix}_API_URL"))
                .ok_or_else(|| format!("缺少 {prefix}_API_URL"))?;
            let models = list(&format!("{prefix}_MODELS"));
            if models.is_empty() {
                return Err(format!("缺少 {prefix}_MODELS").into());
            }
            let gateway = Gateway::load(url, &format!("{prefix}_API_KEY"))?;
            if catalog.gateways.insert(id.clone(), gateway).is_some() {
                return Err(format!("供应商重复：{provider}").into());
            }
            for model in models {
                catalog.add(
                    format!("gateway/{id}/{model}"),
                    model,
                    &format!("gateway:{id}"),
                    &provider,
                );
            }
        }
        if let Some(local) = local {
            for model in std::iter::once(local.to_owned()).chain(list("DOGO_OMLX_MODELS")) {
                catalog.add_local(&model);
            }
        }
        Ok(catalog)
    }

    /// 本机 oMLX 的模型虽然来自同一个服务，但仍按别名单独披露。
    pub(super) fn add_local(&mut self, alias: &str) {
        self.add(
            Self::local_id(alias),
            alias.to_owned(),
            "omlx",
            LOCAL_SOURCE,
        );
    }

    pub(super) fn local_id(alias: &str) -> String {
        format!("omlx/{alias}")
    }

    fn add_default(&mut self, model: &str) -> Result<(), Box<dyn Error>> {
        if !matches!(ModelRef::parse(model), ModelRef::Default(_)) {
            return Err(
                format!("默认网关模型 {model} 与连接前缀冲突，请用 LLM_PROVIDERS 配置").into(),
            );
        }
        self.add(
            model.to_owned(),
            model.to_owned(),
            "gateway",
            DEFAULT_SOURCE,
        );
        Ok(())
    }

    pub(super) fn add(&mut self, id: String, name: String, source_id: &str, source: &str) {
        if self.choices.iter().any(|m| m.id == id) {
            return;
        }
        self.choices.push(ModelChoice {
            label: format!("{name} · {source}"),
            id,
            name,
            source: source.to_owned(),
            source_id: source_id.to_owned(),
        });
    }

    pub fn remote<'a>(&self, id: &'a str) -> Result<(&Gateway, &'a str), &'static str> {
        let (provider, model) = match ModelRef::parse(id) {
            ModelRef::Gateway(rest) => rest.split_once('/').ok_or("模型引用无效")?,
            _ => ("", id),
        };
        Ok((
            self.gateways
                .get(provider)
                .ok_or("未配置模型网关，请在助手设置中选择已配置的模型")?,
            model,
        ))
    }
}

impl Gateway {
    fn load(value: String, key_var: &str) -> Result<Self, Box<dyn Error>> {
        let url = reqwest::Url::parse(&value)?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if url.scheme() != "https" && !(url.scheme() == "http" && local) {
            return Err("模型网关需要 HTTPS 或本机 HTTP 地址".into());
        }
        let api_key = env::var(key_var)
            .ok()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| format!("请设置 {key_var}"))?;
        Ok(Self { url, api_key })
    }
}

fn list(key: &str) -> Vec<String> {
    setting(key)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
