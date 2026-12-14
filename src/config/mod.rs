mod models;
mod providers;
pub(crate) use models::{Catalog, ModelChoice};
pub(crate) use providers::{Provider, Providers, private_file};
use std::{env, error::Error, path::PathBuf};

// ******************************** 启动配置 ********************************

#[derive(Clone)]
pub(crate) struct Gateway {
    pub(crate) url: reqwest::Url,
    pub(crate) api_key: String,
}

/// 本机模型不依赖远程网关。
pub(crate) struct ModelConfig {
    pub(crate) catalog: Providers,
    pub(crate) local_port: u16,
    /// 全部会话同时向上游模型发送请求的名额。
    pub(crate) max_concurrency: usize,
}

pub(crate) struct Config {
    pub(crate) model: ModelConfig,
    pub(crate) local_model: Option<String>,
    /// 创建默认助手时写入的初始模型名。
    pub(crate) default_agent_model: String,
    pub(crate) database_path: PathBuf,
    /// 全部会话中，正在执行和排队等待的用户回合总数上限。
    pub(crate) max_unfinished_turns: usize,
    pub(crate) max_run_steps: usize,
    pub(crate) run_timeout: std::time::Duration,
}

impl Config {
    /// 读取必需的模型配置，并为数据库路径和两个上限提供默认值。
    pub(crate) fn load() -> Result<Self, Box<dyn Error>> {
        let local_model = setting("DOGO_OMLX_MODEL");
        let database_path = env::var_os("DOGO_DB_PATH")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| "dogoharness.sqlite3".into());
        let catalog = Providers::load(Catalog::load()?, &database_path)?;
        let default_agent_model = match catalog.active.choices.first() {
            Some(m) => m.id.clone(),
            None if env::args().nth(1).as_deref() == Some("--stdio")
                || env::var_os("DOGO_WEB_ADMIN_TOKEN").is_some() =>
            {
                crate::llm::chatgpt::saved_models()
                    .ok()
                    .and_then(|m| m.first().map(|c| c.id.clone()))
                    .unwrap_or_else(|| "unconfigured".into())
            }
            None => crate::llm::chatgpt::saved_models()?
                .first()
                .ok_or("请配置至少一个模型或运行 --login-chatgpt")?
                .id
                .clone(),
        };
        Ok(Self {
            local_model,
            default_agent_model,
            model: ModelConfig {
                catalog,
                local_port: env::var("DOGO_OMLX_PORT")
                    .unwrap_or_else(|_| "8000".into())
                    .parse::<std::num::NonZeroU16>()
                    .map_err(|_| "oMLX 端口无效")?
                    .get(),
                max_concurrency: positive_limit("DOGO_MAX_MODEL_CONCURRENCY", 2)?,
            },
            database_path,
            max_run_steps: positive_limit("DOGO_MAX_RUN_STEPS", 64)?,
            run_timeout: std::time::Duration::from_secs(positive_limit(
                "DOGO_RUN_TIMEOUT_SECONDS",
                1800,
            )? as u64),
            max_unfinished_turns: positive_limit("DOGO_MAX_UNFINISHED_TURNS", 16)?,
        })
    }
}

/// 变量缺失时使用默认值，显式设置的值必须是 Tokio 信号量支持的正整数。
fn positive_limit(name: &str, default: usize) -> Result<usize, Box<dyn Error>> {
    let value = match env::var(name) {
        Ok(value) => value,
        Err(env::VarError::NotPresent) => return Ok(default),
        Err(error) => return Err(format!("{name}: {error}").into()),
    };
    let max = tokio::sync::Semaphore::MAX_PERMITS;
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
