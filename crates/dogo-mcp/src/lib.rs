//! 服务绑定和调用协议。只存储授权记录时可关闭 client 特性。
mod bindings;
pub use bindings::{Binding, BindingStore, Catalog, ToolGrant};

#[cfg(feature = "client")]
mod client;
#[cfg(feature = "client")]
pub use client::{CallFailure, McpClient, McpError, McpTools, MissingBinding, ServerConfig};
