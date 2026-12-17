//! 会话运行服务。同步聊天、后台提交、恢复和定时任务经过同一受理流程。
//! 队列锁保护受理、完成与读取快照，不跨越模型推理、工具调用或等待审批。
mod control;
mod error;
mod history;
mod jobs;
mod queue;
mod steering;
mod submit;
mod worker;

pub use error::RunError;
pub use history::Page;
pub use jobs::{Allocation, JobSpec};
pub use queue::Revision;
pub use steering::SteerInput;
pub use submit::{ChatInput, Receipt, Resume};

use crate::{config::RunLimits, llm::ModelClient, store::SqliteStore, tools::ToolResources};
use error::RunResult;
use queue::TurnQueues;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::{Mutex, oneshot};
use tokio_util::task::TaskTracker;

type Reply = oneshot::Sender<RunResult<Value>>;

pub struct RunService {
    store: SqliteStore,
    pub model: ModelClient,
    pub tools: ToolResources,
    limits: RunLimits,
    managed: bool,
    on_finish: Option<fn(i64)>,
    read_only: Vec<&'static str>,
    queues: Mutex<TurnQueues>,
    workers: TaskTracker,
    job_lock: Mutex<()>,
}

impl RunService {
    pub fn new(
        store: SqliteStore,
        model: ModelClient,
        limits: RunLimits,
        policy: crate::config::ToolCallPolicy,
        access: crate::config::HostAccess,
        on_finish: Option<fn(i64)>,
    ) -> rusqlite::Result<Arc<Self>> {
        let managed = access.managed();
        let read_only = interruption_policy();
        store.interrupt_abandoned_runs(&read_only)?;
        let queues = TurnQueues::new(
            limits.max_pending,
            limits.slots.min(limits.max_pending),
            store.allocations()?,
        );
        Ok(Arc::new(Self {
            tools: ToolResources::new(store.clone(), access, policy),
            store,
            model,
            limits,
            managed,
            on_finish,
            read_only,
            queues: Mutex::new(queues),
            workers: TaskTracker::new(),
            job_lock: Mutex::new(()),
        }))
    }

    pub fn managed(&self) -> bool {
        self.managed
    }

    fn set_run_status(&self, run: i64, status: &str, reason: Option<&str>) -> rusqlite::Result<()> {
        self.store
            .set_run_status(run, status, reason, &self.read_only)
    }

    fn with_queues<T>(&self, op: impl FnOnce(&mut TurnQueues) -> T) -> T {
        tokio::task::block_in_place(|| op(&mut self.queues.blocking_lock()))
    }

    fn dispatch(self: &Arc<Self>) {
        for (id, work) in self.with_queues(|q| q.claim()) {
            self.workers.spawn(self.clone().run_queue(id, work));
        }
    }

    pub async fn shutdown(&self) {
        self.with_queues(|q| q.stop_all());
        self.workers.close();
        self.workers.wait().await;
        self.tools.shutdown().await;
    }
}

/// 工作流节点是容器，实际工具各自记账。其余运行期控制动作不会直接修改工作目录。
fn interruption_policy() -> Vec<&'static str> {
    crate::tools::read_only_names()
        .chain(["workflow_stage", "ask_coordinator", "recall_history"])
        .collect()
}

#[cfg(test)]
mod tests;
