//! 组装服务、配置和数据目录。HTTP 和桌面管道共用一套运行服务。
mod api;
mod endpoint;
mod plugins;
use dogo_harness::{
    config::Config,
    llm::{self, ModelClient},
    runs::RunService,
};
use dogo_storage::SqliteStore;
use endpoint::Endpoint;
use std::error::Error;
// ******************************** 程序入口 ********************************

/// 读取配置，打开会话数据库，启动桌面管道或 Web HTTP 服务。
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("--login-chatgpt") => {
            return llm::chatgpt::login().await.map_err(|e| e as Box<dyn Error>);
        }
        Some("--logout-chatgpt") => {
            return llm::chatgpt::logout()
                .await
                .map_err(|e| e as Box<dyn Error>);
        }
        _ => {}
    }
    let endpoint = Endpoint::load()?;
    let config = Config::load()?;
    // 缺少插件时在打开用户数据库、恢复任务和挂载文档之前退出。
    let features = plugins::Features::load()?;
    let plugins = plugins::assemble(features, &plugins::requested_plugins()?)?;
    // A sidecar lock excludes other schedulers without interfering with SQLite's own locks.
    let _database_owner = if config.database_path == std::path::Path::new(":memory:") {
        None
    } else {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let db = options.open(&config.database_path)?;
        let mut lock_path = config.database_path.canonicalize()?.into_os_string();
        lock_path.push(".scheduler.lock");
        let file = options.open(lock_path)?;
        drop(db);
        file.try_lock().map_err(|error| {
            format!("无法独占会话数据库，请先关闭使用此数据库的 DogO 服务：{error}")
        })?;
        Some(file)
    };
    let access = endpoint.access()?;
    let model = ModelClient::new(config.model, &access).await?;
    let store = SqliteStore::open(
        &config.database_path,
        &model.initial_model(access.managed())?,
    )?;
    let store = store.with_default_workspace(default_workspace()?)?;
    let store = if let Endpoint::Desktop {
        documents: Some(root),
        ..
    } = &endpoint
    {
        store.mount_markdown(root, cfg!(feature = "memory") && features.memory)?
    } else {
        store
    };
    let default_agent_id = store.default_agent(config.local_default.as_deref())?;
    let options = plugins::run_options(&plugins);
    let runs = RunService::new(
        store.clone(),
        model,
        config.queue,
        config.tool_policy,
        access,
        options,
        None,
    )?;
    api::serve(endpoint, store, runs, default_agent_id, features, plugins).await
}

/// 服务的进程目录中可能有密钥和数据库。普通会话使用独立的工作目录。
fn default_workspace() -> Result<String, Box<dyn Error>> {
    let path = std::env::var_os("DOGO_DEFAULT_WORKSPACE")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join("Documents/DogO")))
        .ok_or("无法确定主目录，请设置 DOGO_DEFAULT_WORKSPACE")?;
    if !path.is_absolute() {
        return Err("DOGO_DEFAULT_WORKSPACE 需要使用绝对路径".into());
    }
    std::fs::create_dir_all(&path)
        .map_err(|e| format!("无法创建默认工作目录 {}：{e}", path.display()))?;
    Ok(dogo_storage::workspace::normalize_root(
        path.to_str().ok_or("默认工作目录需要使用 UTF-8")?,
    )?)
}
