//! 第 3 站：调度任务。跟着一条消息读到这里时，直接看 dispatch。
//! RunService 的方法分散在多个文件里。submit.rs 接收消息，这里安排执行，worker.rs 负责跑完这一轮。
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
pub use jobs::{JobSpec, ProjectPriority};
pub use queue::Revision;
pub use steering::SteerInput;
pub use submit::{ChatInput, Receipt, Resume};

use crate::{config::QueueConfig, llm::ModelClient, store::SqliteStore, tools::ToolResources};
use error::RunResult;
use queue::TurnQueues;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::{Mutex, oneshot};
use tokio_util::task::TaskTracker;

// ************************************************************************
// 一、哪些资源由所有会话共享？
// ************************************************************************
/// chat 等待结果时使用的发送端。后台任务完成后，用它发回会话数据或错误。
type Reply = oneshot::Sender<RunResult<Value>>;

/// 会话运行服务。不同请求通过 Arc 共享同一份服务，才能看到相同的队列和并发限制。
pub struct RunService {
    store: SqliteStore,
    pub model: ModelClient,
    pub tools: ToolResources,
    managed: bool,
    on_finish: Option<fn(i64)>,
    read_only: Vec<&'static str>,
    /// 修改队列前要拿锁。等待模型、工具或人工审批时会放开锁，其他会话仍能提交。
    queues: Mutex<TurnQueues>,
    /// 跟踪已经启动的后台任务，关闭服务时用它等待这些任务结束。
    workers: TaskTracker,
    job_lock: Mutex<()>,
}

impl RunService {
    // ************************************************************************
    // 二、启动服务时做一次的准备
    // ************************************************************************
    /// 接入存储、模型和工具，读取并发限制，创建所有会话共用的队列。
    pub fn new(
        store: SqliteStore,
        model: ModelClient,
        queue: QueueConfig,
        policy: crate::config::ToolCallPolicy,
        access: crate::config::HostAccess,
        on_finish: Option<fn(i64)>,
    ) -> rusqlite::Result<Arc<Self>> {
        let managed = access.managed();
        let read_only = interruption_policy();
        // 上次进程可能中途退出。先处理遗留的运行记录，避免页面一直显示它们还在执行。
        store.interrupt_abandoned_runs(&read_only)?;
        // max_pending 限制未完成总数，slots 限制同时执行数。并发数不能超过未完成总数。
        let queues = TurnQueues::new(
            queue.max_pending,
            queue.slots.min(queue.max_pending),
            store.project_priorities()?,
        );
        Ok(Arc::new(Self {
            tools: ToolResources::new(store.clone(), access, policy),
            store,
            model,
            managed,
            on_finish,
            read_only,
            queues: Mutex::new(queues),
            workers: TaskTracker::new(),
            job_lock: Mutex::new(()),
        }))
    }

    /// 当前是否使用受管模式？提交任务时会据此决定是否创建审批通道。
    pub fn managed(&self) -> bool {
        self.managed
    }

    /// 把运行状态和原因写入数据库，并告诉存储层哪些操作可以按只读处理。
    fn set_run_status(&self, run: i64, status: &str, reason: Option<&str>) -> rusqlite::Result<()> {
        self.store
            .set_run_status(run, status, reason, &self.read_only)
    }

    // ************************************************************************
    // 三、从排队到执行。submit 和 run_queue 都会调用 dispatch
    // ************************************************************************
    /// 工具方法：拿到队列锁，执行传入的操作，返回时释放锁。
    fn with_queues<T>(&self, op: impl FnOnce(&mut TurnQueues) -> T) -> T {
        tokio::task::block_in_place(|| op(&mut self.queues.blocking_lock()))
    }

    /// 有新消息入队，或旧任务释放名额时，都重新检查哪些会话可以开始执行。
    fn dispatch(self: &Arc<Self>) {
        // 先在锁内调用 queue.rs 的 claim 选好任务。拿到列表后锁就释放了。
        for (id, work) in self.with_queues(|q| q.claim()) {
            // 每条入选的消息启动一个后台任务，入口是 worker.rs 的 run_queue。这里不等它跑完。
            self.workers.spawn(self.clone().run_queue(id, work));
        }
    }

    // ************************************************************************
    // 四、关闭服务与处理中断
    // ************************************************************************
    /// 先通知任务停止，再等后台任务退出，最后关闭它们使用的工具连接。
    pub async fn shutdown(&self) {
        self.with_queues(|q| q.stop_all());
        self.workers.close();
        self.workers.wait().await;
        self.tools.shutdown().await;
    }
}

/// 判断中断风险时，工作流节点本身只代表一组操作。里面真正执行的工具各自有记录。
fn interruption_policy() -> Vec<&'static str> {
    crate::tools::read_only_names()
        .chain(["workflow_stage", "ask_coordinator", "recall_history"])
        .collect()
}

#[cfg(test)]
mod tests;
