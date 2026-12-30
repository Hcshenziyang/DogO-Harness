//! Private, per-database provider book. API responses never contain credentials.
use super::sources::local_alias;
use super::{Catalog, Exposures, Gateway};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
};

/// 从各连接的模型目录自动发现的能力。按完整模型 ID 保存在连接目录，接入新服务无需改代码。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DiscoveredCapabilities {
    #[serde(default)]
    pub images: bool,
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
    #[serde(default)]
    pub reasoning_supported: bool,
    #[serde(default)]
    pub default_effort: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Provider {
    pub name: String,
    pub url: String,
    pub models: Vec<String>,
    pub api_key: String,
    pub input_price: f64,
    pub output_price: f64,
    pub revision: u64,
}

impl Provider {
    fn gateway(&self) -> Result<Gateway, String> {
        if self.name.is_empty()
            || self.name.len() > 40
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err("供应商标识仅允许英文、数字、下划线和短横线".into());
        }
        if self.api_key.trim().is_empty()
            || self.api_key.len() > 8192
            || self.api_key.chars().any(char::is_control)
        {
            return Err("请填写有效的 API Key".into());
        }
        let url = reqwest::Url::parse(&self.url).map_err(|_| "网关 URL 无效")?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !(url.scheme() == "https"
                || url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        {
            return Err("请使用 HTTPS 或本机 HTTP，地址中不能包含凭据或查询参数".into());
        }
        if !["/responses", "/chat/completions"]
            .iter()
            .any(|end| url.path().trim_end_matches('/').ends_with(end))
        {
            return Err("URL 应以 /responses 或 /chat/completions 结尾".into());
        }
        if self.models.is_empty()
            || self.models.len() > 128
            || self.models.iter().collect::<BTreeSet<_>>().len() != self.models.len()
            || self
                .models
                .iter()
                .any(|s| s.is_empty() || s.len() > 150 || s.chars().any(char::is_whitespace))
        {
            return Err("模型列表为空、重复或包含无效名称".into());
        }
        if !(0.0..=1_000_000.0).contains(&self.input_price)
            || !(0.0..=1_000_000.0).contains(&self.output_price)
        {
            return Err("价格超出范围".into());
        }
        Ok(Gateway {
            url,
            api_key: self.api_key.clone(),
        })
    }
}

#[derive(Clone)]
pub(crate) struct Providers {
    base: Catalog,
    pub active: Catalog,
    pub managed: BTreeMap<String, Provider>,
    pub directory: PathBuf,
    /// 每个来源披露到模型选择器的范围。
    pub exposures: Exposures,
    /// 按完整模型 ID 记录连接目录声明的能力。
    pub capabilities: BTreeMap<String, DiscoveredCapabilities>,
}

fn gateway_id(provider: &str, model: &str) -> String {
    format!("gateway/{provider}/{model}")
}

fn valid_provider_key(provider: &str) -> bool {
    !provider.is_empty()
        && provider.len() <= 40
        && provider
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

// 仅整理磁盘记录，新连接请求仍严格校验字段。下次保存时只写入现行格式。
fn stored_providers(data: &[u8]) -> serde_json::Result<BTreeMap<String, Provider>> {
    let mut stored: Value = serde_json::from_slice(data)?;
    if let Some(records) = stored.as_object_mut() {
        for fields in records.values_mut().filter_map(Value::as_object_mut) {
            fields.remove("fallback");
        }
    }
    serde_json::from_value(stored)
}

impl Providers {
    pub fn load(base: Catalog, database: &Path) -> Result<Self, String> {
        let directory = PathBuf::from(format!("{}.connections", database.to_string_lossy()));
        let managed = match std::fs::read(directory.join("providers.json")) {
            Ok(data) => {
                stored_providers(&data).map_err(|_| "模型配置损坏，请检查 providers.json")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err("模型配置不可读".into()),
        };
        let exposures = Exposures::load(&directory)?;
        // 能力目录损坏时不阻塞启动，能力退回内置规则。
        // 旧缓存混有猜测值，不能当作上游声明。
        let capabilities = match std::fs::read(directory.join("upstream-capabilities.json")) {
            Ok(data) => serde_json::from_slice::<BTreeMap<String, Value>>(&data)
                .ok()
                .map(|raw| {
                    raw.into_iter()
                        .filter_map(|(id, value)| {
                            serde_json::from_value::<DiscoveredCapabilities>(value)
                                .ok()
                                .map(|cap| (id, cap))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };
        let mut book = Self {
            active: base.clone(),
            base,
            managed,
            directory,
            exposures,
            capabilities,
        };
        book.rebuild()?;
        Ok(book)
    }

    fn rebuild(&mut self) -> Result<(), String> {
        self.active = self.base.clone();
        for (key, p) in &self.managed {
            if self
                .active
                .gateways
                .insert(key.clone(), p.gateway()?)
                .is_some()
            {
                return Err("该供应商标识已在环境配置中使用".into());
            }
            for model in &p.models {
                self.active.add(
                    format!("gateway/{key}/{model}"),
                    model.clone(),
                    &format!("gateway:{key}"),
                    &p.name,
                );
            }
        }
        // 本机扫描后勾选的 oMLX 模型与 .env 里的配置共用同一个来源。
        for alias in self.exposures.extra("omlx") {
            self.active.add_local(alias);
        }
        Ok(())
    }

    /// 只保留已保存连接的能力记录；删除连接或改名时旧的完整 ID 一并失效。
    fn prune_capabilities(&mut self) {
        let keys: BTreeSet<String> = self.managed.keys().cloned().collect();
        self.capabilities.retain(|id, _| {
            id.strip_prefix("gateway/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(key, _)| keys.contains(key))
        });
    }

    /// 用某次「读取模型列表」的结果替换该连接记录的能力，立即生效并持久化。
    pub fn save_capabilities(
        &mut self,
        provider: &str,
        caps: BTreeMap<String, DiscoveredCapabilities>,
    ) -> Result<(), String> {
        if !valid_provider_key(provider) {
            return Ok(());
        }
        self.capabilities
            .retain(|id, _| !id.starts_with(&format!("gateway/{provider}/")));
        for (model, cap) in caps {
            // 与发现阶段相同的模型 ID 规则，异常目录不写入怪异键名。
            if model.is_empty()
                || model.len() > 150
                || model
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == ',')
            {
                continue;
            }
            self.capabilities.insert(gateway_id(provider, &model), cap);
        }
        private_file(
            &self.directory,
            "upstream-capabilities.json",
            &self.capabilities,
        )
        .map_err(|_| "无法安全保存模型能力")?;
        Ok(())
    }

    pub fn stored_capabilities(&self) -> BTreeMap<String, DiscoveredCapabilities> {
        self.capabilities.clone()
    }

    /// 保存某个来源披露到选择器的模型。API 连接的模型由连接自己的列表决定，
    /// 其余来源的可选模型由调用方给出，本机扫描到的新别名由调用方确认后才写入。
    pub fn expose(
        &mut self,
        source: &str,
        exposed: &[String],
        available: &[String],
    ) -> Result<(), String> {
        if source == "gateway" || source.starts_with("gateway:") {
            return Err("API 连接的模型请在该连接的设置中调整".into());
        }
        let mut candidate = self.clone();
        if source == "omlx" {
            for id in exposed {
                let alias = id
                    .strip_prefix("omlx/")
                    .and_then(local_alias)
                    .ok_or("本机模型 ID 无效")?;
                // .env 已声明或之前保存过的别名不需要重复记录。
                if candidate.active.choices.iter().any(|m| m.id == id.as_str()) {
                    continue;
                }
                let extra = candidate
                    .exposures
                    .extra
                    .entry(source.to_owned())
                    .or_default();
                if !extra.iter().any(|saved| saved == alias) {
                    extra.push(alias.to_owned());
                }
            }
            candidate.rebuild()?;
        }
        // 本机来源以合并后的目录为准，刚勾选的别名已经在其中。
        let available: Vec<String> = if source == "omlx" {
            candidate
                .active
                .choices
                .iter()
                .filter(|m| m.source_id == source)
                .map(|m| m.id.clone())
                .collect()
        } else {
            available.to_vec()
        };
        if available.is_empty() {
            return Err("找不到该模型来源".into());
        }
        if let Some(unknown) = exposed.iter().find(|id| !available.contains(id)) {
            return Err(format!("{unknown} 不在该来源的模型列表中"));
        }
        let hidden: BTreeSet<String> = available
            .into_iter()
            .filter(|id| !exposed.contains(id))
            .collect();
        if hidden.is_empty() {
            candidate.exposures.hidden.remove(source);
        } else {
            candidate.exposures.hidden.insert(source.to_owned(), hidden);
        }
        candidate.exposures.save(&self.directory)?;
        *self = candidate;
        Ok(())
    }

    pub fn view(&self) -> Value {
        json!({"providers":self.managed.values().map(|p|{
            let mut detail=json!(p);
            detail.as_object_mut().unwrap().remove("api_key");
            detail
        }).collect::<Vec<_>>()})
    }

    pub fn update(&mut self, mut p: Provider, delete: bool) -> Result<Value, String> {
        let mut candidate = self.clone();
        let key = p.name.to_ascii_lowercase();
        let existing = self.managed.get(&key);
        if p.revision != existing.map_or(0, |old| old.revision) {
            return Err("供应商版本已更新，请重新载入".into());
        }
        if delete {
            candidate.managed.remove(&key).ok_or("找不到供应商")?;
        } else {
            if p.api_key.is_empty()
                && let Some(old) = existing
            {
                if p.url != old.url {
                    return Err("地址改变时必须重新输入密钥".into());
                }
                p.api_key = old.api_key.clone();
            }
            p.revision += 1;
            candidate.managed.insert(key, p);
        }
        candidate.rebuild()?;
        // 先清理再比较，删除连接或清理失效记录时才写入能力文件。
        candidate.prune_capabilities();
        private_file(&self.directory, "providers.json", &candidate.managed)
            .map_err(|_| "无法安全保存模型设置")?;
        if candidate.capabilities != self.capabilities {
            private_file(
                &self.directory,
                "upstream-capabilities.json",
                &candidate.capabilities,
            )
            .map_err(|_| "无法安全保存模型能力")?;
        }
        *self = candidate;
        Ok(self.view())
    }
}

pub(crate) fn private_file(
    folder: &Path,
    name: &str,
    data: &impl Serialize,
) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(folder)?;
    let meta = folder.symlink_metadata()?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(std::io::Error::other("连接目录权限需为 0700"));
    }
    let root = cap_std::fs::Dir::open_ambient_dir(folder, cap_std::ambient_authority())?;
    let mut tmp = cap_tempfile::TempFile::new(&root)?;
    tmp.as_file().set_permissions(
        <cap_std::fs::Permissions as cap_std::fs::PermissionsExt>::from_mode(0o600),
    )?;
    tmp.write_all(&serde_json::to_vec(data)?)?;
    tmp.as_file().sync_all()?;
    tmp.replace(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Catalog, DEFAULT_SOURCE, LOCAL_SOURCE};

    fn catalog() -> Catalog {
        let mut catalog = Catalog {
            choices: vec![],
            gateways: BTreeMap::new(),
        };
        catalog.add("omlx/local".into(), "local".into(), "omlx", LOCAL_SOURCE);
        catalog.add("remote".into(), "remote".into(), "gateway", DEFAULT_SOURCE);
        catalog
    }

    #[test]
    fn retired_routing_field_only_discarded_in_saved_records() {
        let entry = json!({
            "name":"Demo", "url":"http://127.0.0.1:1/responses", "api_key":"fixture",
            "models":["busy", "ready"], "revision":4, "fallback":"removed"
        });
        assert!(serde_json::from_value::<Provider>(entry.clone()).is_err());
        let data = serde_json::to_vec(&json!({"demo":entry})).unwrap();
        let book = stored_providers(&data).unwrap();
        assert_eq!(book["demo"].gateway().unwrap().api_key, "fixture");
        assert_eq!(book["demo"].revision, 4);
        assert_eq!(book["demo"].models, ["busy", "ready"]);
        assert!(json!(book)["demo"].get("fallback").is_none());
    }

    #[test]
    fn exposure_filters_choices_and_keeps_scanned_local_models() {
        let database = std::env::temp_dir().join(format!(
            "dogo-sources-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut book = Providers::load(catalog(), &database).unwrap();
        // 订阅不在连接目录里，可选模型由调用方给出。
        let subscription = vec!["chatgpt/gpt-5".to_owned()];
        let local = vec!["omlx/local".to_owned()];
        // 网关的模型来自连接本身，不接受披露过滤。
        assert!(book.expose("gateway", &[], &["remote".to_owned()]).is_err());
        // 未知模型和无效别名都不能写入披露范围。
        assert!(
            book.expose("chatgpt", &["chatgpt/missing".into()], &subscription)
                .is_err()
        );
        assert!(
            book.expose("omlx", &["omlx/bad alias".into()], &local)
                .is_err()
        );
        book.expose("chatgpt", &["chatgpt/gpt-5".into()], &subscription)
            .unwrap();
        assert!(!book.exposures.hidden("chatgpt", "chatgpt/gpt-5"));
        book.expose("chatgpt", &[], &subscription).unwrap();
        assert!(book.exposures.hidden("chatgpt", "chatgpt/gpt-5"));
        // 本机扫描后才勾选的模型进入目录，并和其他 oMLX 模型共用来源。
        book.expose(
            "omlx",
            &["omlx/local".into(), "omlx/New-Model".into()],
            &local,
        )
        .unwrap();
        let scanned = book
            .active
            .choices
            .iter()
            .find(|m| m.id == "omlx/New-Model")
            .unwrap();
        assert_eq!(scanned.source_id, "omlx");
        assert_eq!(scanned.label, "New-Model · oMLX 本地");
        assert!(!book.exposures.hidden("omlx", "omlx/New-Model"));

        let reloaded = Providers::load(catalog(), &database).unwrap();
        assert!(reloaded.exposures.hidden("chatgpt", "chatgpt/gpt-5"));
        assert_eq!(reloaded.exposures.extra("omlx"), &["New-Model".to_owned()]);
        assert!(
            reloaded
                .active
                .choices
                .iter()
                .any(|m| m.id == "omlx/New-Model")
        );
        std::fs::remove_dir_all(format!("{}.connections", database.to_string_lossy())).ok();
    }

    #[test]
    fn discovered_capabilities_survive_discover_before_save_and_prune_on_delete() {
        let database = std::env::temp_dir().join(format!(
            "dogo-caps-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut book = Providers::load(catalog(), &database).unwrap();
        let cap = crate::config::DiscoveredCapabilities {
            images: true,
            efforts: Some(vec!["low".into(), "high".into()]),
            reasoning_supported: true,
            default_effort: "high".into(),
        };
        // 界面先「读取模型列表」再保存连接，能力先于连接落盘。
        let caps = BTreeMap::from([("vision".to_owned(), cap.clone())]);
        book.save_capabilities("fresh", caps).unwrap();
        assert!(
            book.stored_capabilities()
                .contains_key("gateway/fresh/vision")
        );

        // 保存同名连接后能力仍然有效；删除连接时一起清理。
        let mut provider = Provider {
            name: "fresh".into(),
            url: "http://127.0.0.1:1/chat/completions".into(),
            models: vec!["vision".into()],
            api_key: "key".into(),
            input_price: 0.0,
            output_price: 0.0,
            revision: 0,
        };
        book.update(provider.clone(), false).unwrap();
        assert!(
            book.stored_capabilities()
                .get("gateway/fresh/vision")
                .is_some_and(|saved| *saved == cap)
        );
        provider.revision = 1;
        book.update(provider, true).unwrap();
        assert!(
            !book
                .stored_capabilities()
                .contains_key("gateway/fresh/vision")
        );

        let reloaded = Providers::load(catalog(), &database).unwrap();
        assert_eq!(reloaded.stored_capabilities().len(), 0);
        std::fs::remove_dir_all(format!("{}.connections", database.to_string_lossy())).ok();
    }
}
