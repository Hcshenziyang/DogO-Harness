//! 调用参数只解析一次。工具、条件匹配和审批卡使用同一个对象。
use serde::{
    Deserialize, Deserializer,
    de::{Error, MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::fmt;

pub(super) struct Arguments(pub Value);

impl<'de> Deserialize<'de> for Arguments {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;

        impl<'de> Visitor<'de> for Fields {
            type Value = Arguments;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("字段名唯一的工具参数对象")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                // 直接读成 Value 会静默覆盖重复字段，破坏内置工具原有的严格检查。
                let mut fields = Map::new();
                while let Some((name, value)) = map.next_entry()? {
                    if fields.insert(name, value).is_some() {
                        return Err(A::Error::custom("工具参数包含重复字段"));
                    }
                }
                Ok(Arguments(Value::Object(fields)))
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

/// 仅为可能写入的 MCP 调用计算摘要。对象键顺序和空白不影响同一性，数组顺序和字段类型保留。
pub(super) fn argument_digest(arguments: &mut Value) -> [u8; 32] {
    use ring::digest::{SHA256, digest};
    arguments.sort_all_objects();
    digest(&SHA256, arguments.to_string().as_bytes())
        .as_ref()
        .try_into()
        .expect("SHA-256 摘要固定为 32 字节")
}

/// 原样展示结构和字段类型。双向文本控制符会改变视觉顺序，使用等价 JSON 转义显示。
pub(super) fn display_arguments(arguments: &Value) -> String {
    use std::fmt::Write;
    let json = serde_json::to_string_pretty(arguments).expect("JSON 参数已成功解析");
    let mut display = String::with_capacity(json.len());
    for ch in json.chars() {
        if matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            write!(display, "\\u{:04x}", ch as u32).unwrap();
        } else {
            display.push(ch);
        }
    }
    display
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn write_identity_ignores_object_order_but_preserves_types_and_array_order() {
        let hash = |raw| {
            let Arguments(mut args) = super::super::parse(raw).unwrap();
            argument_digest(&mut args)
        };
        let a = hash(r#"{"x":{"a":1,"b":[2,3]}}"#);
        assert_eq!(a, hash(r#"{ "x": { "b": [2, 3], "a": 1 } }"#));
        assert_ne!(a, hash(r#"{"x":{"a":"1","b":[2,3]}}"#));
        assert_ne!(a, hash(r#"{"x":{"a":1,"b":[3,2]}}"#));
    }

    #[test]
    fn duplicated_fields_cannot_replace_a_reviewed_target() {
        let repeated = r#"{"path":"allowed","p\u0061th":"other"}"#;
        assert!(super::super::parse::<Arguments>(repeated).is_err());
    }

    #[test]
    fn approval_shows_control_characters_without_changing_the_payload() {
        let args = json!({"path":"abc\u{202e}def","body":"line\n二"});
        let displayed = display_arguments(&args);
        assert!(!displayed.contains('\u{202e}'));
        assert!(displayed.contains("\\u202e"));
        assert_eq!(serde_json::from_str::<Value>(&displayed).unwrap(), args);
    }
}
