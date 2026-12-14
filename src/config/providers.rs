//! Private, per-database provider book. API responses never contain credentials.
use super::{Catalog, Gateway};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Provider {
    pub name: String,
    pub url: String,
    pub models: Vec<String>,
    pub api_key: String,
    pub fallback: String,
    pub input_price: f64,
    pub output_price: f64,
    pub monthly_tokens: u64,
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
            || (!self.fallback.is_empty() && !self.models.contains(&self.fallback))
        {
            return Err("模型列表为空、重复或备用模型不在列表中".into());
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
}

impl Providers {
    pub fn load(base: Catalog, database: &Path) -> Result<Self, String> {
        let directory = PathBuf::from(format!("{}.connections", database.to_string_lossy()));
        let managed = match std::fs::read(directory.join("providers.json")) {
            Ok(data) => {
                serde_json::from_slice(&data).map_err(|_| "模型配置损坏，请检查 providers.json")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err("模型配置不可读".into()),
        };
        let mut book = Self {
            active: base.clone(),
            base,
            managed,
            directory,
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
                    format!("{model} · {}", p.name),
                );
            }
        }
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
        private_file(&self.directory, "providers.json", &candidate.managed)
            .map_err(|_| "无法安全保存模型设置")?;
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
