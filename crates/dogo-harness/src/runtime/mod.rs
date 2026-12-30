//! 第 3 站：调度任务。跟着一条消息读到这里时，先看 `RunService::run`，再看 dispatch。
//! RunService 的方法分散在多个文件里。submit.rs 接收消息，这里安排执行，worker.rs 负责跑完这一轮。
mod control;
pub mod delivery;
mod error;
mod handle;
mod images;
pub use crate::tools::ImageTool;
mod queue;
mod status;
mod steering;
mod submit;
pub mod turn;
mod worker;

pub use crate::events::{
    ApprovalDecision, RunActor, RunEvent, RunEventError, RunEventKind, RunEvents, RunServiceEvent,
    RunServiceEvents, RunStatus,
};
pub use crate::session::{ForkQuestion, Page};
pub use error::{RunError, RunResult};
pub use handle::{RunHandle, RunInference, RunRequest};
pub use queue::{ProjectPriority, Revision};
pub use steering::SteerInput;
pub use submit::{Receipt, Resume};

use crate::{config::QueueConfig, llm::ModelClient, store::SqliteStore, tools::ToolResources};
pub(crate) use queue::TurnQueues;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::{Mutex, broadcast, oneshot};
use tokio_util::task::TaskTracker;

// ************************************************************************
// 一、哪些资源由所有会话共享？
// ************************************************************************
/// chat 等待结果时使用的发送端。后台任务完成后，用它发回会话数据或错误。
type Reply = oneshot::Sender<RunResult<Value>>;

/// 宿主可用的执行能力。缺省不提供流程、文档、后台服务或人工变更选择。
#[derive(Default)]
pub struct RunOptions {
    pub computer_driver: bool,
    pub compression: Option<crate::context::Factory>,
    pub image_tool: Option<&'static ImageTool>,
    pub background: bool,
    pub change_selection: bool,
}

/// 会话运行服务。不同请求通过 Arc 共享同一份服务，才能看到相同的队列和并发限制。
pub struct RunService {
    permissions: std::sync::RwLock<Option<delivery::PermissionDefaults>>,
    delivery_sources: std::sync::OnceLock<Vec<&'static str>>,
    compression: Option<crate::context::Factory>,
    pub(crate) store: SqliteStore,
    pub model: ModelClient,
    pub tools: ToolResources,
    local: bool,
    managed: bool,
    change_selection: bool,
    on_finish: Option<fn(i64)>,
    read_only: Vec<&'static str>,
    /// 修改队列前要拿锁。等待模型、工具或人工审批时会放开锁，其他会话仍能提交。
    queues: Mutex<TurnQueues>,
    /// 跟踪已经启动的后台任务，关闭服务时用它等待这些任务结束。
    workers: TaskTracker,
    /// 服务级事件只负责唤醒传输层；完整历史仍由单次运行观察状态保存。
    events: broadcast::Sender<RunServiceEvent>,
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
        options: RunOptions,
        on_finish: Option<fn(i64)>,
    ) -> rusqlite::Result<Arc<Self>> {
        let capabilities = crate::tools::ToolCapabilities {
            computer_driver: options.computer_driver && access.local(),
            image_tool: options.image_tool,
            background: options.background,
        };
        let managed = access.managed();
        let mut read_only = interruption_policy();
        if let Some(tool) = options.image_tool {
            read_only.push(tool.name);
        }
        // 上次进程可能中途退出。先处理遗留的运行记录，避免页面一直显示它们还在执行。
        store.interrupt_abandoned_runs(&read_only)?;
        // max_pending 限制未完成总数，slots 限制同时执行数。并发数不能超过未完成总数。
        let queues = TurnQueues::new(
            queue.max_pending,
            queue.slots.min(queue.max_pending),
            store.project_priorities()?,
        );
        let (events, _) = broadcast::channel(2048);
        Ok(Arc::new(Self {
            permissions: Default::default(),
            delivery_sources: Default::default(),
            local: access.local(),
            tools: ToolResources::new(store.clone(), access, policy, capabilities),
            store,
            model,
            managed,
            compression: options.compression,
            change_selection: options.change_selection,
            on_finish,
            read_only,
            queues: Mutex::new(queues),
            workers: TaskTracker::new(),
            events,
        }))
    }

    /// 当前是否使用受管模式？提交任务时会据此决定是否创建审批通道。
    pub fn managed(&self) -> bool {
        self.managed
    }

    /// 订阅服务内所有运行的事件。传输层用它唤醒，不应依赖事件保留历史。
    pub fn subscribe(&self) -> RunServiceEvents {
        RunServiceEvents::new(self.events.subscribe())
    }

    /// 运行外控制改变了现有视图时，唤醒传输层重新读取；活动运行同时写入自身事件历史。
    pub fn notify_changed(&self, chat: i64, run: i64) {
        self.with_queues(|queues| self.notify_changed_in(queues, chat, run));
    }

    pub(crate) fn notify_changed_in(&self, queues: &TurnQueues, chat: i64, run: i64) {
        if let Some(observation) = queues.observation(chat, run) {
            observation.publish(None, crate::events::RunEventKind::StateChanged);
        } else {
            let _ = self.events.send(RunServiceEvent {
                conversation_id: chat,
                run_id: run,
                kind: crate::events::RunEventKind::StateChanged,
            });
        }
    }

    /// 会话级修改没有对应 Run 时仍需唤醒已有传输层。
    pub fn notify_conversation(&self, chat: i64) {
        let _ = self.events.send(RunServiceEvent {
            conversation_id: chat,
            run_id: 0,
            kind: crate::events::RunEventKind::StateChanged,
        });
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
    pub(crate) fn with_queues<T>(&self, op: impl FnOnce(&mut TurnQueues) -> T) -> T {
        tokio::task::block_in_place(|| op(&mut self.queues.blocking_lock()))
    }

    /// 有新消息入队，或旧任务释放名额时，都重新检查哪些会话可以开始执行。
    fn dispatch(self: &Arc<Self>) {
        self.with_queues(|q| {
            // TaskTracker 关闭后仍允许 spawn。领取与注册要和关闭互斥，避免退出时漏等任务。
            if self.workers.is_closed() {
                return;
            }
            for (id, work) in q.claim() {
                self.workers.spawn(self.clone().run_queue(id, work));
            }
        });
    }

    // ************************************************************************
    // 四、关闭服务与处理中断
    // ************************************************************************
    /// 管道断开时立即停止受理与派发，不等其余路由和插件退出。
    pub fn begin_shutdown(&self) {
        self.with_queues(|q| {
            if self.workers.close() {
                q.idle_reviews.reset(self);
                q.stop_all(self);
            }
        });
    }

    /// 先通知任务停止，再等后台任务退出，最后关闭它们使用的工具连接。
    pub async fn shutdown(&self) {
        self.begin_shutdown();
        self.workers.wait().await;
        self.tools.shutdown().await;
    }
}

/// 控制请求只读取信息。真正执行的工具各有独立记录。
fn interruption_policy() -> Vec<&'static str> {
    crate::tools::read_only_names()
        .chain([
            "supervisor_decision",
            "supervisor_report",
            "supervisor_review",
            "supervisor_parallel_result",
            "supervisor_reflection",
            "supervisor_experiment",
            "executor_stage",
            "executor_verification",
            "recall_history",
        ])
        .collect()
}

#[cfg(test)]
mod tests;
