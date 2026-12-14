mod agent;
mod agent_loop;
mod api;
mod config;
mod conversation;
mod llm;
mod project;
mod store;
mod tools;

use config::Config;
use llm::ModelClient;
use std::error::Error;
use store::SqliteStore;

// ******************************** 程序入口 ********************************

/// 读取配置，打开会话数据库，启动桌面管道或 Web HTTP 服务。
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("--login-chatgpt") => return llm::chatgpt::login().await,
        Some("--logout-chatgpt") => return llm::chatgpt::logout().await,
        _ => {}
    }
    let config = Config::load()?;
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
    let store = SqliteStore::open(&config.database_path, &config.default_agent_model)?;
    let store = if std::env::args().nth(1).as_deref() == Some("--stdio")
        && let Some(root) = std::env::var_os("DOGO_DOCUMENTS_DIR")
    {
        store.mount_documents(std::path::Path::new(&root))?
    } else {
        store
    };
    store.interrupt_abandoned_runs()?;
    let default_agent_id = store.default_agent(config.local_model.as_deref())?;
    let model = ModelClient::new(config.model)?;
    api::serve(
        model,
        store,
        config.max_unfinished_turns,
        default_agent_id,
        config.max_run_steps,
        config.run_timeout,
    )
    .await
}
