//! 一次运行的公开状态与事件。观察者只读取事实，不参与授权、持久化或执行控制。
use dogo_agent::ToolStatus;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{broadcast, watch};

const EVENT_BUFFER: usize = 1024;
const HISTORY_LIMIT: usize = 2048;

/// 当前运行在本次进程中的状态。数据库仍保存原有状态字符串。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunStatus {
    Queued,
    Running,
    Pausing,
    Stopping,
    Succeeded,
    Failed,
    Cancelled,
    Paused,
    Interrupted,
}

impl RunStatus {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Paused | Self::Interrupted
        )
    }

    pub(crate) fn from_storage(status: &str) -> Self {
        match status {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            "succeeded" => Self::Succeeded,
            "cancelled" => Self::Cancelled,
            "paused" => Self::Paused,
            "interrupted" => Self::Interrupted,
            _ => Self::Failed,
        }
    }
}

/// 产生事件的执行者。子助手与主助手共用同一个 Run，但正文不会串流到父会话。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunActor {
    pub agent_id: i64,
    pub delegated: bool,
    pub temporary_role: Option<String>,
}

impl RunActor {
    pub(crate) fn new(agent_id: i64, delegated: bool, temporary_role: Option<String>) -> Self {
        Self {
            agent_id,
            delegated,
            temporary_role,
        }
    }
}

/// 一次审批的最终处理。关闭表示取消、过期或等待方已经失效。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved { scope: String },
    Denied,
    Closed,
}

/// 对外可见的运行事件。模型完整回复、工具参数和工具输出原文不会进入这里；
/// 审批事件携带现有审批卡，供句柄按审批 ID 作出决定。
#[derive(Clone, Debug, PartialEq)]
pub enum RunEventKind {
    Queued,
    Started,
    Pausing,
    Stopping,
    /// 运行外控制或存储状态发生变化，传输层应重新读取现有视图。
    StateChanged,
    StepStarted {
        step: usize,
    },
    StepFinished {
        step: usize,
    },
    InferenceStarted,
    InferenceFinished {
        failed: bool,
    },
    TextDelta {
        text: String,
    },
    ToolStarted {
        call_id: String,
        name: String,
    },
    ToolProgress {
        call_id: String,
        message: String,
    },
    ToolFinished {
        call_id: String,
        status: ToolStatus,
    },
    ApprovalRequested {
        id: u64,
        card: Value,
    },
    ApprovalResolved {
        id: u64,
        decision: ApprovalDecision,
    },
    Finished {
        status: RunStatus,
        error: Option<String>,
    },
}

impl RunEventKind {
    fn retained(&self) -> bool {
        !matches!(self, Self::TextDelta { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunEvent {
    pub conversation_id: i64,
    pub run_id: i64,
    pub sequence: u64,
    pub actor: Option<RunActor>,
    pub kind: RunEventKind,
}

/// 服务级唤醒事件。传输层只需要会话、运行和变化类型，不依赖单次运行序号。
#[derive(Clone, Debug, PartialEq)]
pub struct RunServiceEvent {
    pub conversation_id: i64,
    pub run_id: i64,
    pub kind: RunEventKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEventError {
    /// 订阅者处理过慢，实时正文可能缺失。生命周期事件和终态会从保留记录补齐。
    Lagged { missed: u64 },
}

/// 等待结果需要的失败分类。公开句柄再把它映射为既有 RunError。
#[derive(Clone, Debug)]
pub(crate) enum RunFailure {
    Invalid(String),
    Conflict(String),
    Missing(String),
    Full,
    Limited,
    Paused,
    Execution(String),
    Internal(String),
}

impl RunFailure {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Invalid(message)
            | Self::Conflict(message)
            | Self::Missing(message)
            | Self::Execution(message)
            | Self::Internal(message) => message.clone(),
            Self::Full => "服务繁忙，消息尚未入队，请稍后重试".into(),
            Self::Limited => "模型服务限流，请稍后重试".into(),
            Self::Paused => "已按请求暂停".into(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ObservationState {
    pub(crate) status: RunStatus,
    pub(crate) completion: Option<Result<Value, RunFailure>>,
}

struct EventState {
    sender: Option<broadcast::Sender<RunEvent>>,
    global: Option<broadcast::Sender<RunServiceEvent>>,
    history: VecDeque<RunEvent>,
    next_sequence: u64,
    started: bool,
    closed: bool,
}

impl EventState {
    fn new(global: Option<broadcast::Sender<RunServiceEvent>>) -> Self {
        let (sender, _) = broadcast::channel(EVENT_BUFFER);
        Self {
            sender: Some(sender),
            global,
            history: VecDeque::new(),
            next_sequence: 1,
            started: false,
            closed: false,
        }
    }

    fn push(
        &mut self,
        conversation_id: i64,
        run_id: i64,
        actor: Option<RunActor>,
        kind: RunEventKind,
    ) {
        let event = RunEvent {
            conversation_id,
            run_id,
            sequence: self.next_sequence,
            actor,
            kind,
        };
        self.next_sequence += 1;
        if event.kind.retained() {
            self.history.push_back(event.clone());
            while self.history.len() > HISTORY_LIMIT {
                // 排队和启动是订阅者理解后续事件的前提，始终保留；优先淘汰更早的步骤或工具事实。
                let removable = self
                    .history
                    .iter()
                    .position(|item| {
                        !matches!(item.kind, RunEventKind::Queued | RunEventKind::Started)
                    })
                    .unwrap_or(0);
                self.history.remove(removable);
            }
        }
        if let Some(sender) = &self.sender {
            let _ = sender.send(event.clone());
        }
        if let Some(global) = &self.global {
            let _ = global.send(RunServiceEvent {
                conversation_id,
                run_id,
                kind: event.kind.clone(),
            });
        }
    }
}

/// 每次受理创建一份观察状态。句柄和事件订阅共享它，Worker 只负责写入事实。
pub(crate) struct RunObservation {
    conversation_id: i64,
    run_id: i64,
    state: watch::Sender<ObservationState>,
    events: Mutex<EventState>,
    finished: AtomicBool,
    interest: AtomicUsize,
}

impl RunObservation {
    pub(crate) fn new(
        conversation_id: i64,
        run_id: i64,
        global: Option<broadcast::Sender<RunServiceEvent>>,
    ) -> Arc<Self> {
        let (state, _) = watch::channel(ObservationState {
            status: RunStatus::Queued,
            completion: None,
        });
        Arc::new(Self {
            conversation_id,
            run_id,
            state,
            events: Mutex::new(EventState::new(global)),
            finished: AtomicBool::new(false),
            interest: AtomicUsize::new(0),
        })
    }

    /// 已结束运行只能观察终态，不能伪造受理时的会话快照。
    pub(crate) fn terminal(
        conversation_id: i64,
        run_id: i64,
        status: RunStatus,
        error: Option<String>,
    ) -> Arc<Self> {
        let failure = RunFailure::Conflict("原运行已结束，无法返回受理时的会话快照".into());
        let (state, _) = watch::channel(ObservationState {
            status,
            completion: Some(Err(failure)),
        });
        let mut events = EventState::new(None);
        events.push(
            conversation_id,
            run_id,
            None,
            RunEventKind::Finished { status, error },
        );
        events.started = true;
        events.closed = true;
        events.sender = None;
        Arc::new(Self {
            conversation_id,
            run_id,
            state,
            events: Mutex::new(events),
            finished: AtomicBool::new(true),
            interest: AtomicUsize::new(0),
        })
    }

    pub(crate) fn observer(self: &Arc<Self>) -> RunObserver {
        RunObserver(Arc::clone(self))
    }

    pub(crate) fn state_receiver(&self) -> watch::Receiver<ObservationState> {
        self.state.subscribe()
    }

    pub(crate) fn status(&self) -> RunStatus {
        self.state.borrow().status
    }

    pub(crate) fn retain(&self) {
        self.interest.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn release(&self) {
        self.interest.fetch_sub(1, Ordering::Relaxed);
    }

    pub(crate) fn wants_completion(&self) -> bool {
        self.interest.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn set_status(&self, status: RunStatus) {
        if self.finished.load(Ordering::Acquire) || status.is_terminal() {
            return;
        }
        self.state.send_if_modified(|state| {
            if state.status.is_terminal()
                || state.status == status
                || (matches!(state.status, RunStatus::Stopping | RunStatus::Pausing)
                    && status == RunStatus::Running)
            {
                return false;
            }
            state.status = status;
            true
        });
    }

    /// 取得执行名额后调用。若启动前已收到暂停或取消，先补启动事件，再补对应状态事件。
    pub(crate) fn mark_started(&self, actor: Option<RunActor>) {
        if self.finished.load(Ordering::Acquire) {
            return;
        }
        let mut events = self.events.lock().unwrap();
        if events.closed || events.started {
            return;
        }
        events.started = true;
        self.set_status(RunStatus::Running);
        events.push(
            self.conversation_id,
            self.run_id,
            actor.clone(),
            RunEventKind::Started,
        );
        match self.status() {
            RunStatus::Pausing => {
                events.push(
                    self.conversation_id,
                    self.run_id,
                    actor,
                    RunEventKind::Pausing,
                );
            }
            RunStatus::Stopping => {
                events.push(
                    self.conversation_id,
                    self.run_id,
                    actor,
                    RunEventKind::Stopping,
                );
            }
            _ => {}
        }
    }

    /// 暂停或取消先更新状态；真正取得执行名额后再公开对应事件，保证生命周期顺序。
    pub(crate) fn transition(
        &self,
        status: RunStatus,
        kind: RunEventKind,
        actor: Option<RunActor>,
    ) {
        if self.finished.load(Ordering::Acquire) {
            return;
        }
        let mut events = self.events.lock().unwrap();
        self.set_status(status);
        if events.started && !events.closed {
            events.push(self.conversation_id, self.run_id, actor, kind);
        }
    }

    pub(crate) fn publish(&self, actor: Option<RunActor>, kind: RunEventKind) {
        let mut events = self.events.lock().unwrap();
        if !events.closed {
            events.push(self.conversation_id, self.run_id, actor, kind);
        }
    }

    pub(crate) fn finish(&self, status: RunStatus, completion: Result<Value, RunFailure>) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let error = completion.as_ref().err().map(RunFailure::message);
        self.state.send_replace(ObservationState {
            status,
            completion: Some(completion),
        });
        let mut events = self.events.lock().unwrap();
        if events.closed {
            return;
        }
        events.push(
            self.conversation_id,
            self.run_id,
            None,
            RunEventKind::Finished { status, error },
        );
        events.closed = true;
        events.sender = None;
    }

    pub(crate) fn subscribe(self: &Arc<Self>) -> RunEvents {
        let (receiver, replay) = {
            let events = self.events.lock().unwrap();
            (
                events.sender.as_ref().map(broadcast::Sender::subscribe),
                events.history.iter().cloned().collect(),
            )
        };
        RunEvents {
            observation: Arc::clone(self),
            receiver,
            replay,
            last_sequence: 0,
        }
    }
}

/// 执行路径使用的轻量发布端。发布不会等待订阅者，也不会影响运行结果。
#[derive(Clone)]
pub(crate) struct RunObserver(Arc<RunObservation>);

impl RunObserver {
    pub(crate) fn publish(&self, actor: Option<RunActor>, kind: RunEventKind) {
        self.0.publish(actor, kind);
    }
}

/// 一次运行的实时事件。晚订阅会先收到保留的生命周期事件，再接收后续事件。
pub struct RunEvents {
    observation: Arc<RunObservation>,
    receiver: Option<broadcast::Receiver<RunEvent>>,
    replay: VecDeque<RunEvent>,
    last_sequence: u64,
}

impl RunEvents {
    pub async fn next(&mut self) -> Option<Result<RunEvent, RunEventError>> {
        loop {
            if let Some(event) = self.replay.pop_front() {
                self.last_sequence = event.sequence;
                return Some(Ok(event));
            }
            let Some(receiver) = &mut self.receiver else {
                return None;
            };
            match receiver.recv().await {
                Ok(event) if event.sequence <= self.last_sequence => continue,
                Ok(event) => {
                    self.last_sequence = event.sequence;
                    return Some(Ok(event));
                }
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    self.resync();
                    return Some(Err(RunEventError::Lagged { missed }));
                }
                Err(broadcast::error::RecvError::Closed) => {
                    self.receiver = None;
                    if self.replay.is_empty() {
                        return None;
                    }
                }
            }
        }
    }

    fn resync(&mut self) {
        let events = self.observation.events.lock().unwrap();
        self.replay.extend(
            events
                .history
                .iter()
                .filter(|event| event.sequence > self.last_sequence)
                .cloned(),
        );
    }
}

/// 服务级事件流只用于唤醒和路由，不保留历史；需要完整生命周期时使用运行句柄订阅。
pub struct RunServiceEvents {
    receiver: broadcast::Receiver<RunServiceEvent>,
}

impl RunServiceEvents {
    pub(crate) fn new(receiver: broadcast::Receiver<RunServiceEvent>) -> Self {
        Self { receiver }
    }

    pub async fn next(&mut self) -> Option<Result<RunServiceEvent, RunEventError>> {
        match self.receiver.recv().await {
            Ok(event) => Some(Ok(event)),
            Err(broadcast::error::RecvError::Lagged(missed)) => {
                Some(Err(RunEventError::Lagged { missed }))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }

    /// 批量唤醒时读取已经到达的事件，不等待下一条。
    pub fn try_next(&mut self) -> Option<Result<RunServiceEvent, RunEventError>> {
        match self.receiver.try_recv() {
            Ok(event) => Some(Ok(event)),
            Err(broadcast::error::TryRecvError::Lagged(missed)) => {
                Some(Err(RunEventError::Lagged { missed }))
            }
            Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed) => {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor() -> Option<RunActor> {
        Some(RunActor::new(7, false, None))
    }

    #[tokio::test]
    async fn late_subscriber_still_receives_lifecycle_and_terminal_events() {
        let observation = RunObservation::new(1, 11, None);
        observation.publish(actor(), RunEventKind::Queued);
        observation.publish(actor(), RunEventKind::Started);
        observation.publish(
            actor(),
            RunEventKind::TextDelta {
                text: "早期正文".into(),
            },
        );
        observation.finish(RunStatus::Succeeded, Ok(Value::Null));

        let mut events = observation.subscribe();
        let mut kinds = Vec::new();
        while let Some(event) = events.next().await {
            kinds.push(event.unwrap().kind);
        }
        assert_eq!(
            kinds,
            [
                RunEventKind::Queued,
                RunEventKind::Started,
                RunEventKind::Finished {
                    status: RunStatus::Succeeded,
                    error: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn transition_before_start_is_reported_after_the_started_event() {
        let observation = RunObservation::new(1, 15, None);
        observation.transition(RunStatus::Stopping, RunEventKind::Stopping, actor());
        observation.mark_started(actor());
        observation.finish(
            RunStatus::Cancelled,
            Err(RunFailure::Conflict("已停止".into())),
        );

        let mut events = observation.subscribe();
        let mut kinds = Vec::new();
        while let Some(event) = events.next().await {
            kinds.push(event.unwrap().kind);
        }
        assert_eq!(
            kinds,
            [
                RunEventKind::Started,
                RunEventKind::Stopping,
                RunEventKind::Finished {
                    status: RunStatus::Cancelled,
                    error: Some("已停止".into()),
                },
            ]
        );
    }

    #[tokio::test]
    async fn terminal_event_is_emitted_once_and_closes_the_stream() {
        let observation = RunObservation::new(1, 12, None);
        let mut events = observation.subscribe();
        observation.publish(actor(), RunEventKind::Started);
        observation.finish(
            RunStatus::Cancelled,
            Err(RunFailure::Conflict("已停止".into())),
        );
        observation.finish(RunStatus::Succeeded, Ok(Value::Null));

        assert!(matches!(
            events.next().await,
            Some(Ok(RunEvent {
                kind: RunEventKind::Started,
                ..
            }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Ok(RunEvent {
                kind: RunEventKind::Finished {
                    status: RunStatus::Cancelled,
                    ..
                },
                ..
            }))
        ));
        assert!(events.next().await.is_none());
        assert_eq!(observation.status(), RunStatus::Cancelled);
    }

    #[tokio::test]
    async fn dropping_a_subscriber_does_not_change_completion() {
        let observation = RunObservation::new(1, 13, None);
        let events = observation.subscribe();
        drop(events);
        observation.finish(RunStatus::Succeeded, Ok(serde_json::json!({"ok": true})));
        let state = observation.state_receiver().borrow().clone();
        assert_eq!(state.status, RunStatus::Succeeded);
        assert!(matches!(state.completion, Some(Ok(Value::Object(_)))));
    }

    #[tokio::test]
    async fn lagged_subscriber_resynchronizes_lifecycle_and_terminal_events() {
        let observation = RunObservation::new(1, 14, None);
        let mut events = observation.subscribe();
        for index in 0..EVENT_BUFFER + 8 {
            observation.publish(
                actor(),
                RunEventKind::TextDelta {
                    text: format!("delta-{index}"),
                },
            );
        }
        observation.publish(actor(), RunEventKind::Started);
        observation.finish(RunStatus::Succeeded, Ok(Value::Null));

        assert!(matches!(
            events.next().await,
            Some(Err(RunEventError::Lagged { .. }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Ok(RunEvent {
                kind: RunEventKind::Started,
                ..
            }))
        ));
        assert!(matches!(
            events.next().await,
            Some(Ok(RunEvent {
                kind: RunEventKind::Finished {
                    status: RunStatus::Succeeded,
                    ..
                },
                ..
            }))
        ));
        assert!(events.next().await.is_none());
    }
}
