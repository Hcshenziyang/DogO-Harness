//! 设置面板按来源分组展示模型订阅和连接。
use crate::config::{CHATGPT_SOURCE, GROK_SOURCE, LOCAL_SOURCE, ModelSource, source_kind};

/// 尚未连接或没有模型的来源仍然占一个格子。
pub(super) fn blank(id: &str, name: &str) -> ModelSource {
    ModelSource {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: source_kind(id),
        state: "off",
        detail: String::new(),
        editable: source_kind(id) != "gateway",
        models: Vec::new(),
    }
}

/// 订阅和本机服务排在前面，随后是 API 连接和本机 CLI。
pub(super) fn rank(id: &str) -> u8 {
    match id {
        "chatgpt" => 0,
        "grok" => 1,
        "omlx" => 2,
        id if id.starts_with("gateway") => 3,
        _ => 4,
    }
}

/// 尚未出现模型时固定来源使用的展示名称。
pub(super) fn source_name(id: &str) -> &'static str {
    match id {
        "chatgpt" => CHATGPT_SOURCE,
        "grok" => GROK_SOURCE,
        "omlx" => LOCAL_SOURCE,
        _ => "",
    }
}
