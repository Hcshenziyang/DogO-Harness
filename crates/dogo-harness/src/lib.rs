//! DogO 的运行策略、协作与工具执行。各传输入口通过 RunService 驱动同一个执行循环。
pub mod agent;
mod cancellation;
pub mod config;
mod context;
mod events;
mod features;
pub mod llm;
pub mod model;
mod project;
pub mod runtime;
mod session;
pub mod tools;

use dogo_storage as store;
use dogo_storage::workspace;
/// 保留既有公开入口，实际运行实现统一收拢到 runtime。
pub use runtime as runs;
