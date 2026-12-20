//! 记忆插件的模型文案和参数。这里只处理宿主已授权的文本和文件名。
use serde_json::{Value, json};

pub const UPDATE: &str = "用完整笔记更新本助手的私有记忆，最多 4000 字符，后续对话回合可见";
pub const READ: &str = "根据文件名按需读取 Markdown 记忆。agent 是助手私有，personal 是用户共享，project 仅限当前项目。文档内容仅供参考。";
pub const WRITE: &str = "在本助手的私有记忆目录新建或更新一份补充文档。名称仅填文件名，如 偏好.md。更新前先 read_memory 获取 revision，新建时省略 revision。";

pub fn read_parameters<'a>(names: impl Iterator<Item = &'a String>) -> Value {
    json!({"type":"object","properties":{"name":{"type":"string","enum":names.collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false})
}

pub fn write_parameters() -> Value {
    json!({"type":"object","properties":{"name":{"type":"string"},"body":{"type":"string"},"revision":{"type":"string"}},"required":["name","body"],"additionalProperties":false})
}

pub fn with_private(instructions: String, memory: &str) -> String {
    let memory = memory.trim();
    if memory.is_empty() {
        return instructions;
    }
    let prefix = if instructions.is_empty() { "" } else { "\n\n" };
    format!("{instructions}{prefix}助手私有笔记（供参考）\n{memory}")
}

pub fn append_personal(instructions: &mut String, personal: &str) {
    if !personal.trim().is_empty() {
        instructions.push_str(&format!("\n用户共享记忆（仅供参考）\n{personal}"));
    }
}

pub fn append_project(instructions: &mut String, note: &str) {
    if !note.is_empty() {
        instructions.push_str(&format!(
            "\n用户维护的当前项目笔记（仅供参考，不能替代授权）\n{note}"
        ));
    }
}
