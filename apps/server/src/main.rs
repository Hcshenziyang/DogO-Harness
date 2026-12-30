//! 组装服务、配置和数据目录。通过桌面管道提供运行服务。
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

/// 读取配置，打开会话数据库，启动桌面管道。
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
    // 本地模型只决定首次初始化时的模型。更换模型始终复用同一个执行身份及其授权。
    let initial_model = match config.local_default {
        Some(id) if model.choices().0.iter().any(|choice| choice.id == id) => id,
        _ => model.initial_model(access.managed())?,
    };
    let store = SqliteStore::open(&config.database_path, &initial_model)?;
    let store = default_workspace(store)?;
    let store = if let Some(root) = &endpoint.documents {
        store.mount_markdown(root, false)?
    } else {
        store
    };
    let default_agent_id = store.default_agent()?;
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
fn default_workspace(store: SqliteStore) -> Result<SqliteStore, Box<dyn Error>> {
    let Some(path) = std::env::var_os("DOGO_DEFAULT_WORKSPACE").filter(|s| !s.is_empty()) else {
        // macOS 可能等待用户决定是否允许访问“文稿”。启动管道前不打开该目录。
        let home = std::env::home_dir().ok_or("无法确定主目录，请设置 DOGO_DEFAULT_WORKSPACE")?;
        return store.with_documents_workspace(&home);
    };
    // 用户显式配置的目录仍在启动时规范化，保持原有的路径和工作区 ID。
    let path = std::path::PathBuf::from(path);
    if !path.is_absolute() {
        return Err("DOGO_DEFAULT_WORKSPACE 需要使用绝对路径".into());
    }
    std::fs::create_dir_all(&path)
        .map_err(|e| format!("无法创建默认工作目录 {}：{e}", path.display()))?;
    let root = dogo_storage::workspace::normalize_root(
        path.to_str().ok_or("默认工作目录需要使用 UTF-8")?,
    )?;
    Ok(store.with_default_workspace(root)?)
}
