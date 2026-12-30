//! 仅将已授权的同步操作交给插件。主库锁不跨越网络等待。
use dogo_plugin_api::{KnowledgePort, SyncUnavailable};
use dogo_storage::SqliteStore;
use serde_json::Value;
pub(super) struct Port(pub SqliteStore);

impl KnowledgePort for Port {
    fn items(&self) -> Result<Value, SyncUnavailable> {
        self.0.sync_items().map_err(|_| SyncUnavailable)
    }
    fn summary(&self) -> Result<Value, SyncUnavailable> {
        self.0.sync_summary().map_err(|_| SyncUnavailable)
    }
    fn bind(&self, device: Option<&str>) -> Result<(), SyncUnavailable> {
        self.0.sync_bind(device).map_err(|_| SyncUnavailable)
    }
    fn configure(&self, enabled: bool, projects: &Value) -> Result<(), SyncUnavailable> {
        self.0
            .sync_configure(enabled, projects)
            .map_err(|_| SyncUnavailable)
    }
    fn dirty(&self) -> Result<bool, SyncUnavailable> {
        self.0.sync_dirty().map_err(|_| SyncUnavailable)
    }
    fn batch(&self, device: &str) -> Result<Value, SyncUnavailable> {
        self.0.sync_batch(device).map_err(|_| SyncUnavailable)
    }
    fn accept(&self, device: &str, batch: &Value, page: &Value) -> Result<(), SyncUnavailable> {
        self.0
            .sync_accept(device, batch, page)
            .map_err(|_| SyncUnavailable)
    }
}
