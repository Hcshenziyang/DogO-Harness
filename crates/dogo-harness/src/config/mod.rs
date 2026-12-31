pub(crate) mod model_capabilities;
mod models;
mod providers;
mod sources;
mod tool_policy;
pub(crate) use models::Catalog;
pub use models::{
    CHATGPT_SOURCE, DEFAULT_SOURCE, GROK_SOURCE, LOCAL_SOURCE, ModelChoice, ModelSource,
    SourceModel, source_kind,
};
pub use providers::{DiscoveredCapabilities, Provider};
pub(crate) use providers::{Providers, private_file};
pub(crate) use sources::{Exposures, local_alias};
use std::{env, error::Error, path::PathBuf};
pub use tool_policy::ToolCallPolicy;
pub(crate) use tool_policy::{Action, Decision as ToolDecision, ToolSource};

// ******************************** 启动配置 ********************************

pub(crate) const DEFAULT_MODEL_CONCURRENCY: usize = 10;
pub(crate) const MAX_MODEL_CONCURRENCY: usize = 256;

#[derive(Clone)]
pub(crate) struct Gateway {
    pub url: reqwest::Url,
    pub api_key: String,
}

/// 本机模型不依赖远程网关。
pub struct ModelConfig {
    pub(crate) catalog: Providers,
    pub local_port: u16,
    /// 全部会话同时向上游模型发送请求的名额。
    pub max_concurrency: usize,
}

/// 入口在组装时声明可用能力。管理接口授权不能隐式打开本机 CLI 或个人技能目录。
pub enum HostAccess {
    Standard,
    Local { data_dir: String },
}

impl HostAccess {
    pub fn managed(&self) -> bool {
        !matches!(self, Self::Standard)
    }
    pub(crate) fn local(&self) -> bool {
        matches!(self, Self::Local { .. })
    }
}

#[cfg(test)]
pub(crate) fn test_gateway(url: &str) -> Gateway {
    Gateway {
        url: reqwest::Url::parse(url).expect("测试网关地址有效"),
        api_key: "test".into(),
    }
}

/// 全局任务队列的容量。
pub struct QueueConfig {
    /// 所有会话中尚未完成的回合总数上限，包含正在执行的回合。
    pub max_pending: usize,
}

impl QueueConfig {
    fn load() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            max_pending: positive_limit(
                "DOGO_MAX_UNFINISHED_TURNS",
                16,
                tokio::sync::Semaphore::MAX_PERMITS,
            )?,
        })
    }
}

pub struct Config {
    pub model: ModelConfig,
    pub local_default: Option<String>,
    pub database_path: PathBuf,
    pub queue: QueueConfig,
    pub tool_policy: ToolCallPolicy,
}

impl Config {
    /// 读取启动配置。选择默认模型时，才按需访问已有的订阅记录。
    pub fn load() -> Result<Self, Box<dyn Error>> {
        let local_model = setting("DOGO_OMLX_MODEL");
        let database_path = env::var_os("DOGO_DB_PATH")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| "dogoharness.sqlite3".into());
        let catalog = Providers::load(Catalog::load(local_model.as_deref())?, &database_path)?;
        Ok(Self {
            local_default: local_model.as_deref().map(Catalog::local_id),
            model: ModelConfig {
                catalog,
                local_port: env::var("DOGO_OMLX_PORT")
                    .unwrap_or_else(|_| "8000".into())
                    .parse::<std::num::NonZeroU16>()
                    .map_err(|_| "oMLX 端口无效")?
                    .get(),
                max_concurrency: positive_limit(
                    "DOGO_MAX_MODEL_CONCURRENCY",
                    DEFAULT_MODEL_CONCURRENCY,
                    MAX_MODEL_CONCURRENCY,
                )?,
            },
            database_path,
            queue: QueueConfig::load()?,
            tool_policy: ToolCallPolicy::load()?,
        })
    }
}

/// 变量缺失时使用默认值，显式设置的值必须是范围内的正整数。
fn positive_limit(name: &str, default: usize, max: usize) -> Result<usize, Box<dyn Error>> {
    let value = match env::var(name) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => return Ok(default),
        Err(error) => return Err(format!("{name}: {error}").into()),
    };
    value
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=max).contains(n))
        .ok_or_else(|| format!("{name} 必须是 1 到 {max} 之间的整数").into())
}

fn setting(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
