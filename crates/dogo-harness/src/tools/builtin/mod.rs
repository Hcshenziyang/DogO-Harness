//! 内置工具目录。每项在所属模块一起声明参数、所需能力、执行效果和处理函数。
//! 委派需要新建会话，保留在执行循环。MCP 的声明和连接来自本次快照。
mod commands;
mod documents;
#[cfg(feature = "memory")]
mod memory;
mod workspace;

use super::{
    ToolSnapshot,
    access::Access,
    outcome::{Effect, Output},
    router::Call,
};
use dogo_agent::ToolError;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

/// 验证命令和历史展示复用真实的前台命令名。
pub(crate) const RUN_COMMAND: &str = commands::RUN_COMMAND.name;

pub(super) const TOOLS: &[Builtin] = &[
    #[cfg(feature = "memory")]
    memory::MEMORY_UPDATE,
    workspace::MOVE_FILE,
    workspace::DELETE_FILE,
    workspace::WRITE_FILE,
    commands::START_SERVICE,
    commands::SERVICE_OUTPUT,
    commands::STOP_SERVICE,
    commands::RUN_COMMAND,
    workspace::EDIT_FILE,
    workspace::EDIT_RANGE,
    workspace::SEARCH_FILES,
    workspace::READ_FILE,
    documents::LOAD_SKILL,
    #[cfg(feature = "memory")]
    memory::READ_MEMORY,
    #[cfg(feature = "memory")]
    memory::WRITE_MEMORY,
];

pub(super) struct Builtin {
    pub name: &'static str,
    pub access: Access,
    pub effect: Effect,
    pub description: &'static str,
    pub parameters: fn(&ToolSnapshot) -> Value,
    pub invoke: for<'a> fn(Call<'a>) -> BoxFuture<'a, Result<Output, ToolError>>,
}

fn strings(names: &[&str]) -> Value {
    let properties = names
        .iter()
        .map(|key| (key.to_string(), json!({"type":"string"})))
        .collect::<serde_json::Map<_, _>>();
    json!({"type":"object","properties":properties,"required":names,"additionalProperties":false})
}
