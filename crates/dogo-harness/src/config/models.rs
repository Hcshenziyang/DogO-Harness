use crate::model::ModelRef;
use serde::Serialize;
use std::{collections::BTreeMap, env, error::Error};

use super::{Gateway, setting};

#[derive(Clone, Serialize)]
pub struct ModelChoice {
    pub id: String,
    pub label: String,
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
                    format!("{model} · {provider}"),
                );
            }
        }
        if let Some(local) = local {
            for model in std::iter::once(local.to_owned()).chain(list("DOGO_OMLX_MODELS")) {
                catalog.add(Self::local_id(&model), format!("{model} · oMLX"));
            }
        }
        Ok(catalog)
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
        self.add(model.to_owned(), model.to_owned());
        Ok(())
    }

    pub(super) fn add(&mut self, id: String, label: String) {
        if !self.choices.iter().any(|m| m.id == id) {
            self.choices.push(ModelChoice { id, label });
        }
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
