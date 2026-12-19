//! 运行监视读取核心产生的状态和修订号，不参与执行、授权或持久化决策。
use crate::runtime::{Revision, RunResult, RunService};
use serde_json::{Value, json};
use std::collections::HashMap;

impl RunService {
    pub fn progress(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            self.store.info(id)?;
            Ok(self
                .store
                .add_progress(id, q.progress(id), self.managed())?)
        })
    }

    pub fn timeline(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            let progress = self
                .store
                .add_progress(id, q.progress(id), self.managed())?;
            Ok(json!({"progress":progress,"version":self.store.timeline_version(id)?}))
        })
    }

    pub fn revisions(&self) -> HashMap<i64, Revision> {
        self.with_queues(|q| q.revisions())
    }
}
