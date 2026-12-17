//! 进程级工具调用策略。宿主启动时解析一次，助手、项目和远端工具均不能修改。
//! 规则只能增加限制。Allow 表示继续走原有权限、沙箱和工具自身的审批。
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::Path,
};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToolSource {
    Builtin,
    Mcp,
}

#[derive(Debug, Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    #[default]
    Allow,
    Deny,
    Ask,
}

// 省略条件才表示不限范围。显式写 null 不能悄悄扩大一条放行规则的适用范围。
fn specified<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    #[serde(default, deserialize_with = "specified")]
    source: Option<ToolSource>,
    #[serde(default, deserialize_with = "specified")]
    tool: Option<String>,
    #[serde(default, deserialize_with = "specified")]
    agent_id: Option<i64>,
    #[serde(default, deserialize_with = "specified")]
    workspace_id: Option<i64>,
    #[serde(default)]
    when: BTreeMap<String, Value>,
    action: Action,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallPolicy {
    default: Action,
    rules: Vec<Rule>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Decision<'a> {
    pub action: Action,
    pub rule: &'a str,
}

impl ToolCallPolicy {
    pub(super) fn load() -> Result<Self, String> {
        let Some(path) = env::var_os("DOGO_TOOL_POLICY_PATH") else {
            return Ok(Self::default());
        };
        let path = Path::new(&path);
        let read = || {
            let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
            Self::parse(&text)
        };
        read().map_err(|e| format!("DOGO_TOOL_POLICY_PATH 无法加载 {} · {e}", path.display()))
    }

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let policy: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let mut ids = BTreeSet::new();
        for rule in &policy.rules {
            let id = &rule.id;
            if id.trim().is_empty()
                || id.trim() != id
                || id.chars().any(char::is_control)
                || id == "default"
                || !ids.insert(id)
            {
                return Err(format!("工具规则标识无效或重复 {id:?}"));
            }
            if rule.agent_id.is_some_and(|id| id <= 0)
                || rule.workspace_id.is_some_and(|id| id <= 0)
                || rule.tool.as_ref().is_some_and(|name| {
                    name.is_empty()
                        || name.len() > 64
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
            {
                return Err(format!("工具规则 {id} 的助手、工作目录或工具名无效"));
            }
            for pointer in rule.when.keys() {
                if !pointer.starts_with('/') {
                    return Err(format!("工具规则 {id} 的条件需要以 / 开头"));
                }
                let mut chars = pointer.chars();
                while let Some(ch) = chars.next() {
                    if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
                        return Err(format!("工具规则 {id} 的 JSON Pointer 转义无效"));
                    }
                }
            }
        }
        Ok(policy)
    }

    /// 首条命中生效。所有条件同时满足，区分字段缺失、JSON null、数字和字符串。
    pub(crate) fn decide(
        &self,
        source: ToolSource,
        tool: &str,
        agent: i64,
        workspace: Option<i64>,
        args: &Value,
    ) -> Decision<'_> {
        for rule in &self.rules {
            if rule.source.is_none_or(|s| s == source)
                && rule.tool.as_deref().is_none_or(|name| name == tool)
                && rule.agent_id.is_none_or(|id| id == agent)
                && rule.workspace_id.is_none_or(|id| Some(id) == workspace)
                && rule
                    .when
                    .iter()
                    .all(|(pointer, expected)| args.pointer(pointer) == Some(expected))
            {
                return Decision {
                    action: rule.action,
                    rule: &rule.id,
                };
            }
        }
        Decision {
            action: self.default,
            rule: "default",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn first_matching_rule_uses_real_identity_and_typed_arguments() {
        let policy = ToolCallPolicy::parse(r#"{
            "default":"deny",
            "rules":[
                {"id":"remove","tool":"mcp__notes__change","source":"mcp","agent_id":2,"workspace_id":9,
                 "when":{"/rows/0/a~1b~0":3,"/confirm":null},"action":"ask"},
                {"id":"other","source":"mcp","action":"allow"}
            ]}"#).unwrap();
        let args = json!({"rows":[{"a/b~":3}],"confirm":null});
        let decide = |agent, workspace, tool, params: &Value| {
            policy.decide(ToolSource::Mcp, tool, agent, workspace, params)
        };
        let name = "mcp__notes__change";
        assert_eq!(
            decide(2, Some(9), name, &args),
            Decision {
                action: Action::Ask,
                rule: "remove"
            }
        );
        for decision in [
            decide(1, Some(9), name, &args),
            decide(2, None, name, &args),
            decide(2, Some(8), name, &args),
            decide(2, Some(9), "mcp__notes__other", &args),
            decide(
                2,
                Some(9),
                name,
                &json!({"rows":[{"a/b~":"3"}],"confirm":null}),
            ),
            decide(2, Some(9), name, &json!({"rows":[{"a/b~":3}]})),
        ] {
            assert_eq!(
                decision,
                Decision {
                    action: Action::Allow,
                    rule: "other"
                }
            );
        }
        assert_eq!(
            policy
                .decide(ToolSource::Builtin, "write_file", 2, Some(9), &args)
                .action,
            Action::Deny
        );
        assert_eq!(
            ToolCallPolicy::default()
                .decide(ToolSource::Builtin, "read_file", 1, None, &args)
                .action,
            Action::Allow
        );
    }

    #[test]
    fn published_example_matches_the_documented_actions() {
        let policy = ToolCallPolicy::parse(include_str!(
            "../../../../docs/规划/tool-policy.example.json"
        ))
        .unwrap();
        for (op, expected) in [
            ("delete", Action::Deny),
            ("read", Action::Allow),
            ("update", Action::Ask),
        ] {
            assert_eq!(
                policy
                    .decide(
                        ToolSource::Mcp,
                        "mcp__knowledge__notes",
                        1,
                        None,
                        &json!({"change":{"op":op}})
                    )
                    .action,
                expected
            );
        }
        for name in ["run_command", "delete_file"] {
            assert_eq!(
                policy
                    .decide(ToolSource::Builtin, name, 1, None, &json!({}))
                    .action,
                Action::Ask
            );
        }
    }

    #[test]
    fn malformed_rules_never_fall_back_to_allow() {
        for rules in [
            r#"[{"id":"bad","action":"ignore"}]"#,
            r#"[{"id":"bad","action":"deny","source":"unknown"}]"#,
            r#"[{"id":"bad","action":"deny","tol":"read_file"}]"#,
            r#"[{"id":"bad","action":"deny","tool":""}]"#,
            r#"[{"id":"bad","action":"deny","agent_id":0}]"#,
            r#"[{"id":"bad","action":"deny","workspace_id":0}]"#,
            r#"[{"id":"legacy","action":"allow","project_id":1}]"#,
            r#"[{"id":"bad","action":"allow","agent_id":null}]"#,
            r#"[{"id":"bad","action":"allow","tool":null}]"#,
            r#"[{"id":"default","action":"deny"}]"#,
            r#"[{"id":"x","action":"allow"},{"id":"x","action":"deny"}]"#,
            r#"[{"id":"bad","action":"deny","when":{"not/a/pointer":1}}]"#,
            r#"[{"id":"bad","action":"ask","when":{"/x~2":false}}]"#,
        ] {
            let text = format!(r#"{{"default":"allow","rules":{rules}}}"#);
            assert!(ToolCallPolicy::parse(&text).is_err(), "{rules}");
        }
    }
}
