//! 内置工具目录。每项在所属模块一起声明参数、所需能力、执行效果和处理函数。
//! 委派需要新建会话，保留在执行循环。MCP 的声明和连接来自本次快照。
mod commands;
mod documents;
mod workspace;

use super::{
    ToolSnapshot, TurnTools,
    access::Access,
    outcome::{Effect, Output},
    parse,
};
use futures_util::future::BoxFuture;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// 验证命令和历史展示复用真实的前台命令名。
pub(crate) const RUN_COMMAND: &str = commands::RUN_COMMAND.name;

pub(super) const TOOLS: &[Builtin] = &[
    documents::MEMORY_UPDATE,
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
    documents::READ_MEMORY,
    documents::WRITE_MEMORY,
];

pub(super) fn find(name: &str) -> Option<&'static Builtin> {
    TOOLS.iter().find(|tool| tool.name == name)
}

pub(super) struct Builtin {
    pub name: &'static str,
    pub access: Access,
    pub effect: Effect,
    pub description: &'static str,
    pub parameters: fn(&ToolSnapshot) -> Value,
    pub invoke: for<'a> fn(Call<'a>) -> BoxFuture<'a, Result<Output, String>>,
}

/// 只有经调度器完成快照和实时授权核验的请求才交给内置处理器。
pub(super) struct Call<'a> {
    pub tools: &'a TurnTools,
    pub snapshot: &'a ToolSnapshot,
    pub run_id: i64,
    pub step: i64,
    pub arguments: &'a str,
}

impl Call<'_> {
    fn parse<T: DeserializeOwned>(&self) -> Result<T, String> {
        parse(self.arguments)
    }
}

fn strings(names: &[&str]) -> Value {
    let properties = names
        .iter()
        .map(|key| (key.to_string(), json!({"type":"string"})))
        .collect::<serde_json::Map<_, _>>();
    json!({"type":"object","properties":properties,"required":names,"additionalProperties":false})
}
