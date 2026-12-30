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
}

#[derive(Default)]
struct State {
    messages: Vec<(String, Vec<String>)>,
    applied: usize,
    closed: bool,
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
            pause: CancellationToken::new(),
        }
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
        state.superseded.clone()
    }

    /// 与写入持有同一把锁。新指令和最终答复同时到达时，要么重问，要么明确拒绝迟到的指令。
    pub(crate) fn accept_reply(&self, final_answer: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.applied < state.messages.len() {
            return false;
        }
        state.closed |= final_answer;
        true
    }
}
