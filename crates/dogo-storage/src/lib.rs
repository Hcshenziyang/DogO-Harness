//! DogO 的 SQLite 和本地文件存储。这里只负责记录、事务与文件写回。
//! 执行者选择、权限判定和上下文裁剪由调用方负责。
pub mod agent;
pub mod cancellation;
pub mod conversation;
mod documents;
pub mod project;
mod sqlite;
pub mod workspace;
pub use documents::DocumentRoot;
pub use sqlite::*;
