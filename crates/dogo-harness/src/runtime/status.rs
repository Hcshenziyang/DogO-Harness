//! 会话状态供进度接口、Web 事件流和桌面管道使用，独立于全局监视面板。
use super::{Revision, RunResult, RunService};
use serde_json::{Value, json};
use std::collections::HashMap;

impl RunService {
    /// 当前会话的排队、执行和审批状态。
    pub fn progress(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            self.store.info(id)?;
            Ok(self
                .store
                .add_progress(id, q.progress(id), self.managed())?)
        })
    }

    /// Web 重连时用同一份快照同步进度与历史版本。
    pub fn timeline(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            let progress = self
                .store
                .add_progress(id, q.progress(id), self.managed())?;
            Ok(json!({"progress":progress,"version":self.store.timeline_version(id)?}))
        })
    }

    /// 桌面管道比较修订号，只唤醒发生变化的会话。
    pub fn revisions(&self) -> HashMap<i64, Revision> {
        self.with_queues(|q| q.revisions())
    }
}
