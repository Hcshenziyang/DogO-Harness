//! 只在完整的工具批次之间把用户的补充要求加入主助手历史。
use super::MessageHistory;
use serde_json::json;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Steering {
    state: Mutex<State>,
    // 只唤醒尚未获得名额的请求。恢复原运行时会创建新的 Steering。
    pause: CancellationToken,
    inbox: tokio::sync::Notify,
    progress: tokio::sync::Notify,
    execution: tokio::sync::Notify,
}

#[derive(Default)]
struct State {
    messages: Vec<(String, Vec<String>)>,
    applied: usize,
    closed: bool,
    // 初始化期间拒绝把普通讨论误投为引导。未启用调度的路径仍可直接引导。
    direct: bool,
    listening: bool,
    pending: usize,
    discussion_rev: u64,
    // 执行者局部控制与运行级 pause/cancel 独立。新分派不继承前一个执行者的命令。
    execution_id: usize,
    suspended: bool,
    instructions: Vec<serde_json::Value>,
    merged: bool,
    batches: usize,
    // 到时只唤醒调度判断，预约本身没有修改目标或执行操作的能力。
    reminders: Vec<(i64, usize)>,
    // 直接引导优先于此前受理、尚未判定的讨论。
    last_question: i64,
    superseded_through: i64,
    // 只有尚未分派的发言与当前执行共享直接引导边界。
    independent: std::collections::HashSet<i64>,
    model: Option<String>,
    // 只作废本次推理尚未启动的调用，不停止整个 Run 或中断已经开始的副作用。
    superseded: CancellationToken,
}

impl Steering {
    pub(crate) fn new(messages: Vec<(String, Vec<String>)>) -> Self {
        Self {
            state: Mutex::new(State {
                messages,
                ..State::default()
            }),
            ..Default::default()
        }
    }

    pub(crate) fn direct(&self) {
        let mut state = self.state.lock().unwrap();
        state.direct = true;
        state.discussion_rev += 1;
    }

    pub(crate) fn listen(&self, pending: usize, latest: i64) {
        let mut state = self.state.lock().unwrap();
        state.listening = true;
        state.pending = pending;
        state.last_question = latest;
        state.discussion_rev += 1;
    }

    pub(crate) fn completed_batches(&self, count: usize) {
        self.state.lock().unwrap().batches = count;
    }

    pub(crate) fn batches(&self) -> usize {
        self.state.lock().unwrap().batches
    }

    pub(crate) fn remind(&self, id: i64, batch: usize) {
        self.state.lock().unwrap().reminders.push((id, batch));
    }

    pub(crate) fn due(&self, batch: usize) -> Vec<i64> {
        self.state
            .lock()
            .unwrap()
            .reminders
            .iter()
            .filter_map(|(id, deadline)| (*deadline <= batch).then_some(*id))
            .collect()
    }

    pub(crate) fn discussion_state(&self) -> (Option<bool>, u64) {
        let state = self.state.lock().unwrap();
        (
            (!state.direct).then_some(state.listening && !state.closed),
            state.discussion_rev,
        )
    }

    pub(crate) fn pending_discussion(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && state.pending != 0 && state.applied == state.messages.len()
    }

    /// 收到新的问题或直接引导时唤醒。存在正在处理的讨论本身不触发忙轮询。
    pub(crate) async fn incoming(&self) {
        self.inbox.notified().await;
    }

    pub(crate) async fn settled(&self) {
        while self.pending_discussion() {
            self.progress.notified().await;
        }
    }

    pub(crate) fn independent(&self, id: i64) {
        self.state.lock().unwrap().independent.insert(id);
    }

    pub(crate) fn changed_discussion(&self) {
        self.state.lock().unwrap().discussion_rev += 1;
    }

    pub(crate) fn note_merge(&self) {
        self.state.lock().unwrap().merged = true;
    }

    pub(crate) fn take_merge(&self) -> bool {
        std::mem::take(&mut self.state.lock().unwrap().merged)
    }

    pub(crate) fn begin_execution(&self, id: usize) {
        let mut state = self.state.lock().unwrap();
        state.execution_id = id;
        state.suspended = false;
        state.instructions.clear();
        self.execution.notify_one();
    }

    pub(crate) fn execution_status(&self) -> (usize, bool) {
        let state = self.state.lock().unwrap();
        (state.execution_id, state.suspended)
    }

    pub(crate) fn control_execution(&self, id: usize, command: serde_json::Value) -> bool {
        let mut state = self.state.lock().unwrap();
        if id == 0
            || id != state.execution_id
            || state.closed
            || state.messages.len() != state.applied
        {
            return false;
        }
        match command["action"].as_str() {
            Some("pause_agent") => state.suspended = true,
            Some("resume_agent") => state.suspended = false,
            Some("stop_agent") => {
                state.suspended = false;
                state.instructions.clear();
                state.instructions.push(command);
            }
            _ => state.instructions.push(command),
        }
        self.execution.notify_one();
        true
    }

    pub(crate) async fn boundary(&self) -> Vec<serde_json::Value> {
        loop {
            {
                let mut state = self.state.lock().unwrap();
                if !state.suspended || state.closed || state.messages.len() != state.applied {
                    return std::mem::take(&mut state.instructions);
                }
            }
            self.execution.notified().await;
        }
    }

    // 受理、最终交付和明确引导使用同一把锁，讨论本身不使任何推理失效。
    pub(crate) fn discuss<E>(&self, save: impl FnOnce() -> Result<i64, E>) -> Result<bool, E> {
        let mut state = self.state.lock().unwrap();
        if state.closed || !state.listening {
            return Ok(false);
        }
        let id = save()?;
        if id <= 0 {
            return Ok(false);
        }
        state.last_question = id;
        state.pending += 1;
        state.discussion_rev += 1;
        self.inbox.notify_one();
        Ok(true)
    }

    /// 一次提交讨论答复及可选的执行变更。新指令与工具回执分开处理，已发生的副作用不可重放。
    pub(crate) fn resolve_discussion<E>(
        &self,
        id: i64,
        instruction: Option<&str>,
        save: impl FnOnce(Option<usize>, bool) -> Result<bool, E>,
    ) -> Result<bool, E> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.pending == 0 {
            return Ok(false);
        }
        let superseded = id <= state.superseded_through && !state.independent.contains(&id);
        let instruction = instruction.filter(|_| !superseded);
        if !save(instruction.map(|_| state.messages.len() + 1), superseded)? {
            return Ok(false);
        }
        state.independent.remove(&id);
        state.pending -= 1;
        self.progress.notify_one();
        state.discussion_rev += 1;
        if let Some(change) = instruction {
            state.messages.push((change.into(), vec![]));
            self.execution.notify_one();
            state.superseded.cancel();
        }
        Ok(true)
    }

    pub(crate) fn show_model(&self, model: &str) {
        self.state.lock().unwrap().model = Some(model.to_owned());
    }

    pub(crate) fn model(&self) -> Option<String> {
        self.state.lock().unwrap().model.clone()
    }

    pub(crate) fn request_pause(&self) {
        self.state.lock().unwrap().closed = true;
        self.pause.cancel();
        self.execution.notify_one();
        self.progress.notify_one();
        self.inbox.notify_one();
    }

    pub(crate) async fn pause_requested(&self) {
        self.pause.cancelled().await;
    }

    // 只中止尚无外部副作用的模型请求。工具仍走审批、取消和结果核对路径。
    pub(crate) fn supersession(&self) -> CancellationToken {
        self.state.lock().unwrap().superseded.clone()
    }

    pub(crate) fn applied(&self) -> usize {
        self.state.lock().unwrap().applied
    }

    pub(crate) fn revision(&self) -> (usize, usize, bool) {
        let state = self.state.lock().unwrap();
        (state.messages.len(), state.applied, state.closed)
    }

    pub(crate) fn snapshot(&self) -> (Vec<(String, Vec<String>)>, usize, bool) {
        let state = self.state.lock().unwrap();
        (state.messages.clone(), state.applied, state.closed)
    }

    /// 先持久化再向执行循环公开。与接收最终答复互斥，锁内不等待模型或工具。
    pub(crate) fn append<E>(
        &self,
        message: &str,
        images: Vec<String>,
        save: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Ok(false);
        }
        save(state.messages.len() + 1)?;
        state.superseded_through = state.last_question;
        self.execution.notify_one();
        self.progress.notify_one();
        self.inbox.notify_one();
        state.messages.push((message.to_owned(), images));
        state.superseded.cancel();
        Ok(true)
    }

    /// 仅主助手调用。恢复时已写进本轮断点的前缀不能重复注入。
    pub(crate) fn apply(&self, history: &mut MessageHistory, offset: usize) -> CancellationToken {
        let mut state = self.state.lock().unwrap();
        if state.applied == 0 && !state.messages.is_empty() {
            state.applied = history.messages()[offset..]
                .iter()
                .filter(|m| m["role"] == "user" && m["dogo_steer"].is_number())
                .count()
                .min(state.messages.len());
        }
        if state.applied < state.messages.len() {
            let items = state
                .messages
                .iter()
                .enumerate()
                .skip(state.applied)
                .map(|(i, (message, images))| {
                    let mut item =
                        json!({"type":"message","role":"user","content":message,"dogo_steer":i+1});
                    if !images.is_empty() {
                        item["dogo_images"] = json!(images);
                    }
                    item
                })
                .collect();
            history.add_output(items);
            state.applied = state.messages.len();
        }
        if state.superseded.is_cancelled() {
            state.superseded = CancellationToken::new();
        }
        if state.pending != 0 {
            self.inbox.notify_one();
        }
        state.superseded.clone()
    }

    /// 与写入持有同一把锁。新指令和最终答复同时到达时，要么重问，要么明确拒绝迟到的指令。
    pub(crate) fn accept_reply(&self, final_answer: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.applied < state.messages.len()
            || (final_answer && (state.pending > 0 || state.merged))
        {
            return false;
        }
        state.closed |= final_answer;
        true
    }
}
