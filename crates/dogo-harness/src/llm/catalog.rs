//! 从连接的模型目录嗅探能力声明。各家目录字段名不一致，这里只认常见写法，
//! 其余情况退回内置规则，接入新服务不需要修改代码。
use crate::config::DiscoveredCapabilities;
use serde_json::Value;
use std::collections::BTreeMap;

/// 已知思考档位的展示顺序。目录里出现其他值时按出现顺序排在后面。
pub(crate) const KNOWN_EFFORTS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

/// 只接收 Chat Completions `reasoning_effort` 常见的取值；过长的或含异常字符的值忽略。
fn valid_effort(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value.len() <= 16
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// 目录里某个模型条目的能力声明。
pub(crate) fn from_entry(entry: &Value) -> Option<DiscoveredCapabilities> {
    let images = images(entry);
    let efforts = efforts(entry);
    if !images && efforts.is_empty() {
        return None;
    }
    let mut discovered = DiscoveredCapabilities {
        images,
        default_effort: String::new(),
        efforts,
    };
    discovered.default_effort = default_effort(entry, &discovered.efforts);
    Some(discovered)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(true) => true,
        Value::String(text) => text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("yes"),
        _ => false,
    }
}

/// 视觉输入：先看明确的布尔声明，再看模态列表里是否包含 image。显式 false 优先。
fn images(entry: &Value) -> bool {
    let flags = entry["capabilities"].as_object();
    for name in ["image_input", "image", "vision"] {
        if let Some(flags) = flags
            && let Some(flag) = flags.get(name)
        {
            if truthy(flag) {
                return true;
            }
            if flag == &Value::Bool(false) {
                return false;
            }
        }
    }
    for flag in [&entry["vision"], &entry["supports_images"]] {
        if truthy(flag) {
            return true;
        }
        if flag == &Value::Bool(false) {
            return false;
        }
    }
    [
        &entry["input_modalities"],
        &entry["architecture"]["input_modalities"],
        &entry["capabilities"]["input_modalities"],
        &entry["modalities"]["input"],
        &entry["modalities"],
    ]
    .iter()
    .any(|list| {
        list.as_array().is_some_and(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .any(|item| item.to_ascii_lowercase().contains("image"))
        })
    })
}

/// 思考档位：优先取目录里列出的档位值，只声明支持推理时退回常见默认三档。
fn efforts(entry: &Value) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    fn record(found: &mut Vec<String>, value: Option<&str>) {
        if let Some(value) = value.map(str::trim).filter(|value| valid_effort(value))
            && !found.iter().any(|known| known == value)
        {
            found.push(value.to_ascii_lowercase());
        }
    }
    for levels in [
        &entry["supported_reasoning_levels"],
        &entry["reasoning_levels"],
        &entry["capabilities"]["supported_reasoning_levels"],
        &entry["capabilities"]["reasoning_levels"],
        // Go 式声明：capabilities.reasoning 是 {supported, effort:[...]} 对象。
        &entry["capabilities"]["reasoning"]["effort"],
        &entry["reasoning"]["levels"],
    ] {
        if let Some(items) = levels.as_array() {
            for item in items {
                record(&mut found, item.as_str().or_else(|| {
                    ["effort", "level", "name", "value", "id"]
                        .iter()
                        .find_map(|key| item[*key].as_str())
                }));
            }
        }
    }
    let reasoning = &entry["capabilities"]["reasoning"];
    let declares_reasoning = truthy(reasoning)
        || truthy(&reasoning["supported"])
        || entry["supported_parameters"]
            .as_array()
            .is_some_and(|params| {
                params
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|p| p == "reasoning" || p == "reasoning_effort")
            });
    if found.is_empty() && declares_reasoning {
        for effort in ["low", "medium", "high"] {
            record(&mut found, Some(effort));
        }
    }
    // 已知档位按固定顺序展示，未知档位保持目录顺序。
    let mut ordered: Vec<String> = KNOWN_EFFORTS
        .iter()
        .filter(|known| found.iter().any(|found| found == *known))
        .map(|known| (*known).to_owned())
        .collect();
    ordered.extend(found.into_iter().filter(|value| {
        !KNOWN_EFFORTS.iter().any(|known| *known == value.as_str())
    }));
    ordered
}

fn default_effort(entry: &Value, efforts: &[String]) -> String {
    for value in [
        &entry["default_reasoning_level"],
        &entry["capabilities"]["default_reasoning_level"],
        &entry["reasoning"]["default_effort"],
        &entry["default_effort"],
    ] {
        if let Some(value) = value.as_str().map(str::trim).filter(|value| valid_effort(value)) {
            let value = value.to_ascii_lowercase();
            if efforts.contains(&value) {
                return value;
            }
            return String::new();
        }
    }
    String::new()
}

/// 批量解析目录条目，返回按模型 ID 索引的能力。
pub(crate) fn from_body(body: &Value) -> BTreeMap<String, DiscoveredCapabilities> {
    let mut caps = BTreeMap::new();
    if let Some(items) = body["data"].as_array() {
        for item in items {
            if let (Some(id), Some(cap)) = (item["id"].as_str(), from_entry(item)) {
                caps.insert(id.to_owned(), cap);
            }
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_openai_style_levels_and_modalities() {
        let entry = json!({
            "id": "kimi-k3",
            "input_modalities": ["text", "image"],
            "supported_reasoning_levels": [{"effort": "high"}, {"effort": "low"}, "ultra", 7],
        });
        let cap = from_entry(&entry).unwrap();
        assert!(cap.images);
        assert_eq!(cap.efforts, ["low", "high", "ultra"]);
        assert_eq!(cap.default_effort, "");

        let entry = json!({
            "id": "m2",
            "capabilities": {"image_input": false, "reasoning_levels": ["off", "max"]},
            "reasoning": {"levels": ["medium"], "default_effort": "max"},
        });
        let cap = from_entry(&entry).unwrap();
        assert!(!cap.images);
        assert_eq!(cap.efforts, ["off", "medium", "max"]);
        assert_eq!(cap.default_effort, "max");
    }

    #[test]
    fn openrouter_style_parameters_and_architecture() {
        let entry = json!({
            "id": "vendor/m2",
            "architecture": {"input_modalities": ["text", "image"]},
            "supported_parameters": ["temperature", "reasoning_effort"],
            "pricing": {},
        });
        let cap = from_entry(&entry).unwrap();
        assert!(cap.images);
        assert_eq!(cap.efforts, ["low", "medium", "high"]);

        let plain = json!({"id": "vendor/text", "supported_parameters": ["temperature"]});
        assert!(from_entry(&plain).is_none());
    }

    #[test]
    fn opencode_go_catalog_schema_is_recognized() {
        let entry = json!({
            "id": "deepseek-v4.1-flash",
            "type": "chat",
            "modalities": {"input": ["text", "image/jpeg", "image/png"], "output": ["text"]},
            "capabilities": {
                "tools": {"supported": true},
                "reasoning": {"supported": true, "effort": ["low", "high", "max"]},
            },
            "api": {"chat-completions": {}},
        });
        let cap = from_entry(&entry).unwrap();
        assert!(cap.images);
        assert_eq!(cap.efforts, ["low", "high", "max"]);
        assert_eq!(cap.default_effort, "");

        let text_only = json!({
            "id": "text-only",
            "modalities": {"input": ["text"], "output": ["text"]},
            "capabilities": {"tools": {"supported": true}},
        });
        assert!(from_entry(&text_only).is_none());
    }

    #[test]
    fn explicit_false_wins_and_defaults_must_be_listed() {
        let entry = json!({
            "id": "m3",
            "input_modalities": ["text", "image"],
            "capabilities": {"image_input": false, "reasoning_levels": ["high", "medium"]},
            "default_reasoning_level": "high",
        });
        let cap = from_entry(&entry).unwrap();
        assert!(!cap.images);
        assert_eq!(cap.efforts, ["medium", "high"]);
        assert_eq!(cap.default_effort, "high");
    }
}
