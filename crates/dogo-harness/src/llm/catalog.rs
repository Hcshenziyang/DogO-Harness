//! 从连接的模型目录嗅探能力声明。各家目录字段名不一致，这里只认常见写法，
//! 不在目录缓存里填补缺失数据，档位由本地配置另行兜底。
use crate::config::{DiscoveredCapabilities, model_capabilities::valid_effort};
use serde_json::Value;
use std::collections::BTreeMap;

/// 已知思考档位的展示顺序。目录里出现其他值时按出现顺序排在后面。
pub(crate) const KNOWN_EFFORTS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

/// 目录里某个模型条目的能力声明；不在这里填充推测值，避免写进上游缓存。
pub(crate) fn from_entry(entry: &Value) -> Option<DiscoveredCapabilities> {
    let images = images(entry);
    let reasoning = &entry["capabilities"]["reasoning"];
    let unsupported = *reasoning == false || reasoning["supported"] == false;
    let efforts = if unsupported {
        Some(Vec::new())
    } else {
        efforts(entry)
    };
    let reasoning_supported = !unsupported
        && (truthy(reasoning)
            || truthy(&reasoning["supported"])
            || entry["supported_parameters"]
                .as_array()
                .is_some_and(|params| {
                    params
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|p| p == "reasoning" || p == "reasoning_effort")
                }));
    if !images && efforts.is_none() && !reasoning_supported {
        return None;
    }
    let default_effort = default_effort(entry);
    Some(DiscoveredCapabilities {
        images,
        efforts,
        reasoning_supported,
        default_effort,
    })
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Bool(true) => true,
        Value::String(text) => {
            text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("yes")
        }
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

/// None 表示没有档位声明；空列表表示上游明确未提供可选档位。
fn efforts(entry: &Value) -> Option<Vec<String>> {
    let mut found = Vec::new();
    let mut listed = false;
    for levels in [
        &entry["supported_reasoning_levels"],
        &entry["reasoning_levels"],
        &entry["capabilities"]["supported_reasoning_levels"],
        &entry["capabilities"]["reasoning_levels"],
        &entry["capabilities"]["reasoning"]["effort"],
        &entry["reasoning"]["levels"],
    ] {
        if let Some(items) = levels.as_array() {
            listed = true;
            for item in items {
                if let Some(value) = item
                    .as_str()
                    .or_else(|| {
                        ["effort", "level", "name", "value", "id"]
                            .iter()
                            .find_map(|key| item[*key].as_str())
                    })
                    .map(str::trim)
                    .filter(|value| valid_effort(value))
                {
                    let value = value.to_ascii_lowercase();
                    if !found.contains(&value) {
                        found.push(value);
                    }
                }
            }
        }
    }
    // 已知档位先按固定顺序展示，未知档位保持目录顺序。
    found.sort_by_key(|value| {
        KNOWN_EFFORTS
            .iter()
            .position(|known| *known == value)
            .unwrap_or(KNOWN_EFFORTS.len())
    });
    listed.then_some(found)
}

fn default_effort(entry: &Value) -> String {
    [
        &entry["default_reasoning_level"],
        &entry["capabilities"]["default_reasoning_level"],
        &entry["reasoning"]["default_effort"],
        &entry["default_effort"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|value| valid_effort(value))
    .map(str::to_ascii_lowercase)
    .unwrap_or_default()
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
        assert_eq!(cap.efforts.unwrap(), ["low", "high", "ultra"]);
        assert_eq!(cap.default_effort, "");

        let entry = json!({
            "id": "m2",
            "capabilities": {"image_input": false, "reasoning_levels": ["off", "max"]},
            "reasoning": {"levels": ["medium"], "default_effort": "max"},
        });
        let cap = from_entry(&entry).unwrap();
        assert!(!cap.images);
        assert_eq!(cap.efforts.unwrap(), ["off", "medium", "max"]);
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
        assert_eq!(cap.efforts, None);
        assert!(cap.reasoning_supported);

        let plain = json!({"id": "vendor/text", "supported_parameters": ["temperature"]});
        assert!(from_entry(&plain).is_none());
    }

    #[test]
    fn declarations_distinguish_missing_explicit_and_disabled_levels() {
        let mut entry = json!({
            "id": "openai/gpt-6.2-sol",
            "supported_parameters": ["tools", "reasoning_effort"],
        });
        let declared = from_entry(&entry).unwrap();
        assert!(declared.reasoning_supported);
        assert_eq!(declared.efforts, None);

        entry["supported_reasoning_levels"] = json!(["low", "medium", "high"]);
        assert_eq!(
            from_entry(&entry).unwrap().efforts.unwrap(),
            ["low", "medium", "high"]
        );
        entry["supported_reasoning_levels"] = json!([]);
        assert_eq!(from_entry(&entry).unwrap().efforts, Some(vec![]));
        entry["capabilities"] = json!({"reasoning": false});
        entry["supported_reasoning_levels"] = json!(["high"]);
        let disabled = from_entry(&entry).unwrap();
        assert_eq!(disabled.efforts, Some(vec![]));
        assert!(!disabled.reasoning_supported);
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
        assert_eq!(cap.efforts.unwrap(), ["low", "high", "max"]);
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
        assert_eq!(cap.efforts.unwrap(), ["medium", "high"]);
        assert_eq!(cap.default_effort, "high");
    }
}
