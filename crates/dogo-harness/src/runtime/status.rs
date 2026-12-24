//! 桌面会话进度与事件修订号。
use super::{Revision, RunResult, RunService};
use serde_json::Value;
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

    /// 桌面管道比较修订号，只唤醒发生变化的会话。
    pub fn revisions(&self) -> HashMap<i64, Revision> {
        self.with_queues(|q| q.revisions())
    }
}
