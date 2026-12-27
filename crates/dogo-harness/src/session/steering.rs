//! 只在完整的工具批次之间把用户的补充要求加入主助手历史。
use super::MessageHistory;
use serde_json::json;
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct Steering(Mutex<State>);

#[derive(Default)]
struct State {
    messages: Vec<(String, Vec<String>)>,
    applied: usize,
    closed: bool,
    // 只作废本次推理尚未启动的调用，不停止整个 Run 或中断已经开始的副作用。
    superseded: CancellationToken,
}

impl Steering {
    pub(crate) fn new(messages: Vec<(String, Vec<String>)>) -> Self {
        Self(Mutex::new(State {
            messages,
            ..State::default()
        }))
    }

    pub(crate) fn close(&self) {
        self.0.lock().unwrap().closed = true;
    }

    /// 与接收本轮最终回复互斥。单独发给后台成员的文字不会作废主助手进行中的推理。
    pub(crate) fn while_open<E>(&self, save: impl FnOnce() -> Result<(), E>) -> Result<bool, E> {
        let state = self.0.lock().unwrap();
        if state.closed {
            return Ok(false);
        }
        save()?;
        Ok(true)
    }

    pub(crate) fn applied(&self) -> usize {
        self.0.lock().unwrap().applied
    }

    pub(crate) fn revision(&self) -> (usize, usize, bool) {
        let state = self.0.lock().unwrap();
        (state.messages.len(), state.applied, state.closed)
    }

    pub(crate) fn snapshot(&self) -> (Vec<(String, Vec<String>)>, usize, bool) {
        let state = self.0.lock().unwrap();
        (state.messages.clone(), state.applied, state.closed)
    }

    /// 先持久化再向执行循环公开。与接收最终答复互斥，锁内不等待模型或工具。
    pub(crate) fn append<E>(
        &self,
        message: &str,
        images: Vec<String>,
        save: impl FnOnce(usize) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut state = self.0.lock().unwrap();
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
        let mut state = self.0.lock().unwrap();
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
        let mut state = self.0.lock().unwrap();
        if state.applied < state.messages.len() {
            return false;
        }
        state.closed |= final_answer;
        true
    }
}
