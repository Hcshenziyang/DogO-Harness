//! 只在回调期间借用事件内容。观察者不参与授权、持久化和循环控制。
use crate::{Error, ToolCall, ToolOutput};
use dogo_ai::{Completion, TextSink};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishReason {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug)]
pub enum Event<'a> {
    AgentStarted,
    AgentFinished {
        reason: FinishReason,
    },
    StepStarted {
        step: usize,
    },
    StepFinished {
        step: usize,
    },
    InferenceStarted,
    TextDelta(&'a str),
    Completion(&'a Completion),
    InferenceFinished {
        error: Option<&'a Error>,
    },
    ToolStarted(&'a ToolCall),
    ToolProgress {
        call_id: &'a str,
        message: &'a str,
    },
    /// 只有执行器拿到确定的 ToolOutput 才上报。取消或致命错误时由 AgentFinished 收尾。
    ToolFinished(&'a ToolOutput),
}

/// 同步接收事件。工具可能并发上报，按 call_id 关联结果。耗时工作应由宿主另行处理。
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event<'_>);
}

impl EventSink for () {
    fn emit(&self, _: Event<'_>) {}
}

/// 在 Future 被丢弃时也要关闭正在执行的步骤和回合，不能把取消当作运行失败。
pub(crate) struct Lifecycle<'a> {
    events: &'a dyn EventSink,
    step: usize,
    inferring: bool,
    pub reason: FinishReason,
}

impl<'a> Lifecycle<'a> {
    pub fn start(events: &'a dyn EventSink) -> Self {
        let lifecycle = Self {
            events,
            step: 0,
            inferring: false,
            reason: FinishReason::Cancelled,
        };
        lifecycle.emit(Event::AgentStarted);
        lifecycle
    }

    pub fn next_step(&mut self) -> usize {
        self.finish_step();
        self.step += 1;
        self.emit(Event::StepStarted { step: self.step });
        self.step
    }

    pub fn start_inference(&mut self) {
        self.inferring = true;
        self.emit(Event::InferenceStarted);
    }

    pub fn finish_inference(&mut self, error: Option<&Error>) {
        self.inferring = false;
        self.emit(Event::InferenceFinished { error });
    }

    fn finish_step(&self) {
        if self.step > 0 {
            self.emit(Event::StepFinished { step: self.step });
        }
    }
}

impl EventSink for Lifecycle<'_> {
    fn emit(&self, event: Event<'_>) {
        // 观察者没有控制权。仅隔离观察回调的 panic，绝不捕获 Runtime 和工具执行错误。
        let _ = catch_unwind(AssertUnwindSafe(|| self.events.emit(event)));
    }
}

impl Drop for Lifecycle<'_> {
    fn drop(&mut self) {
        if self.inferring {
            let cancelled: Error = "模型请求已取消".into();
            self.finish_inference(Some(&cancelled));
        }
        self.finish_step();
        self.emit(Event::AgentFinished {
            reason: self.reason,
        });
    }
}

/// 一次模型请求独享一个适配器。即使只订阅事件，没有额外的文本缓冲区，
/// 已经对外发送的正文也要阻止模型连接静默重试。
pub(crate) struct TextEvents<'a> {
    events: &'a dyn EventSink,
    partial: Option<&'a dyn TextSink>,
    sent: AtomicBool,
}

impl<'a> TextEvents<'a> {
    pub fn new(events: &'a dyn EventSink, partial: Option<&'a dyn TextSink>) -> Self {
        Self {
            events,
            partial,
            sent: AtomicBool::new(false),
        }
    }
}

impl TextSink for TextEvents<'_> {
    fn push(&self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.sent.store(true, Ordering::Relaxed);
        if let Some(partial) = self.partial {
            partial.push(delta);
        }
        self.events.emit(Event::TextDelta(delta));
    }

    fn has_output(&self) -> bool {
        self.sent.load(Ordering::Relaxed) || self.partial.is_some_and(TextSink::has_output)
    }
}
