//! 与 UI、数据库和异步执行器无关的单助手循环。
//!
//! 直接使用 [Agent] 注册模型和工具。需要运行期授权、独立审查或恢复时，
//! 实现 [Runtime] 并调用 [run]，两条路径共用同一套消息和执行顺序。
mod agent;
mod event;
mod history;
mod outcome;
mod runtime;

pub use agent::{Agent, Tool};
pub use dogo_ai::{Error, Result, ToolCall};
pub use event::{Event, EventSink, FinishReason};
pub use history::MessageHistory;
pub use outcome::{ToolError, ToolOutput, ToolStatus};
pub use runtime::{
    Checkpoint, Decision, Finish, Prepared, Runtime, run, run_with_events, validate_model_output,
};
