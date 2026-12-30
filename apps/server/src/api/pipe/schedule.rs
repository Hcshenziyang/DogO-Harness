//! 已提交请求和正在执行的请求分别设限。慢调用不能耗尽控制请求的名额。
use super::frame::Envelope;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lane {
    Control,
    Normal,
    Slow,
    Maintenance,
}

impl Lane {
    pub fn for_request(request: &Envelope) -> Self {
        let path = request.route();
        let post = request.method == "POST";
        let stop_login = post
            && path == "grok"
            && serde_json::from_str::<serde_json::Value>(request.body.get())
                .ok()
                .is_some_and(|body| matches!(body["action"].as_str(), Some("cancel" | "logout")));
        if post && matches!(path, "local-data/backup" | "local-data/restore") {
            Self::Maintenance
        } else if stop_login
            || (request.method == "DELETE" && path.contains("/turns/"))
            || (post
                && (path.contains("/commands/")
                    || ["/pause", "/permission", "/steer", "/discuss", "/window"]
                        .iter()
                        .any(|s| path.ends_with(s))))
        {
            Self::Control
        } else if (post
            && (matches!(
                path,
                "knowledge-sync"
                    | "grok"
                    | "providers/models"
                    | "model-sources/local"
                    | "model-sources/cli"
            ) || ["/branch-summary", "/compare", "/messages"]
                .iter()
                .any(|s| path.ends_with(s))))
            || path.contains("/mcp/")
        {
            Self::Slow
        } else {
            Self::Normal
        }
    }

    pub fn timeout(self, requested: Option<u64>) -> Duration {
        let max = match self {
            Self::Slow => 600_000,
            Self::Normal => 30_000,
            Self::Control => 15_000,
            Self::Maintenance => unreachable!(),
        };
        Duration::from_millis(requested.unwrap_or(max).clamp(1, max))
    }
}

struct Active {
    lane: Lane,
    bytes: usize,
    cancel: CancellationToken,
}

pub(super) struct Schedule {
    active: HashMap<Option<u64>, Active>,
    normal: Arc<Semaphore>,
    slow: Arc<Semaphore>,
    control: Arc<Semaphore>,
}

impl Schedule {
    pub fn new() -> Self {
        Self {
            active: HashMap::new(),
            normal: Arc::new(Semaphore::new(8)),
            slow: Arc::new(Semaphore::new(4)),
            control: Arc::new(Semaphore::new(4)),
        }
    }

    pub fn accept(
        &mut self,
        id: Option<u64>,
        lane: Lane,
        bytes: usize,
    ) -> Result<CancellationToken, &'static str> {
        if self.active.contains_key(&id) {
            return Err("请求编号重复");
        }
        if lane == Lane::Maintenance && self.active.values().any(|entry| entry.lane == Lane::Slow)
            || self
                .active
                .values()
                .any(|entry| entry.lane == Lane::Maintenance)
        {
            return Err("备份和恢复需要独占本地服务，请等待当前请求完成");
        }
        let cap = match lane {
            Lane::Normal => 24,
            Lane::Slow | Lane::Control => 8,
            Lane::Maintenance => 1,
        };
        let count = self
            .active
            .values()
            .filter(|entry| entry.lane == lane)
            .count();
        let total: usize = self
            .active
            .values()
            .filter(|entry| entry.lane == lane)
            .map(|entry| entry.bytes)
            .sum();
        if count >= cap || total + bytes > 48 * 1024 * 1024 {
            return Err("本地请求过多，尚未执行，请稍后重试");
        }
        let cancel = CancellationToken::new();
        self.active.insert(
            id,
            Active {
                lane,
                bytes,
                cancel: cancel.clone(),
            },
        );
        Ok(cancel)
    }

    pub fn pool(&self, lane: Lane) -> Arc<Semaphore> {
        match lane {
            Lane::Control => self.control.clone(),
            Lane::Slow => self.slow.clone(),
            Lane::Normal => self.normal.clone(),
            Lane::Maintenance => unreachable!(),
        }
    }

    pub fn cancel(&self, id: u64) {
        if let Some(active) = self.active.get(&Some(id))
            && active.lane != Lane::Maintenance
        {
            active.cancel.cancel();
        }
    }

    pub fn serial(&self) -> bool {
        self.active.contains_key(&None)
    }
    pub fn finish(&mut self, id: Option<u64>) {
        self.active.remove(&id);
    }
}
