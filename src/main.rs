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

/// 读取配置，打开会话数据库，再用共享的模型客户端启动 HTTP API。
#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let config = Config::load()?;
    let store = SqliteStore::open(&config.database_path, &config.default_agent_model)?;
    let model = ModelClient::new(config.model)?;
    api::serve(model, store, config.max_unfinished_turns).await
}
