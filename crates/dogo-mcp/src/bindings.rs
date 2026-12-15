//! 助手持有的 MCP 绑定和授权目录。持久化数据不包含活动连接、进程或凭证。
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Catalog = BTreeMap<String, ToolGrant>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolGrant {
    pub original: String,
    #[serde(default)]
    pub connection: String,
    pub enabled: bool,
    pub discovered: bool,
}

/// 持久化记录只含服务和工具的标识及授权。连接参数随活动连接一起释放。
pub struct Binding {
    pub profile_key: String,
    pub id: i64,
    pub name: String,
    pub transport: String,
    pub revision: i64,
    pub catalog: Catalog,
}

/// 提供当前助手的授权目录。调用方独立管理连接，存储实现负责检查助手存在并隔离不同助手。
pub trait BindingStore: Send + Sync + 'static {
    type Error: std::error::Error + Send + Sync + 'static;
    fn bindings(&self, agent_id: i64) -> Result<Vec<Binding>, Self::Error>;
    fn save_binding(
        &self,
        agent_id: i64,
        id: Option<i64>,
        name: &str,
        transport: &str,
        catalog: &Catalog,
        profile: Option<&str>,
    ) -> Result<(i64, i64, String), Self::Error>;
    fn remove_binding(&self, agent_id: i64, id: i64) -> Result<bool, Self::Error>;
}
