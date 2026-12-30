//! 模型提出可复核的建议，宿主按实际受阻次数和授权状态筛选。候选文档不执行任何动作。
use super::{Result, Value};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Permission,
    Tool,
    Skill,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gap {
    kind: Kind,
    suggestion: String,
}

fn repeated(obstacles: &Value) -> bool {
    ["blocked", "repeat", "failures", "failed", "not_executed"]
        .iter()
        .any(|k| obstacles[k].as_u64().unwrap_or_default() >= 2)
}

/// 旧版工具建议也只能生成待人工处理的提议，且须先排除权限或调用参数等原因。
pub(super) fn tool_proposal<'a>(reply: &'a Value, obstacles: &Value) -> Option<&'a str> {
    (repeated(obstacles)
        && obstacles["denied"].as_u64().unwrap_or_default() == 0
        && obstacles["not_executed"].as_u64().unwrap_or_default() == 0
        && reply["gap"]["kind"] == "tool")
        .then(|| reply["gap"]["suggestion"].as_str())
        .flatten()
}

pub(super) fn candidate(reply: &Value, obstacles: &Value) -> Result<Option<String>> {
    let mut text = match reply.get("candidate") {
        Some(Value::Null) | None => String::new(),
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => return Err("策略候选无效".into()),
    };
    let count = |key: &str| obstacles[key].as_u64().unwrap_or_default();
    if repeated(obstacles) {
        // 审批拒绝不能被报告为待安装的能力。未执行还可能有参数错误，证据不足时保持待查。
        let section = if count("denied") > 0 {
            Some((
                "权限受限",
                "沿用当前授权，请用户决定是否调整。无需新增工具或 Skill。".to_owned(),
            ))
        } else if let Some(gap) = reply.get("gap").filter(|g| !g.is_null()) {
            let gap: Gap = serde_json::from_value(gap.clone())?;
            let suggestion = gap.suggestion.trim().to_string();
            if suggestion.is_empty()
                || suggestion.chars().count() > 400
                || suggestion.contains(['\n', '\r'])
            {
                return Err("能力缺口建议无效".into());
            }
            Some(match gap.kind {
                Kind::Permission => ("授权范围待核实", suggestion),
                _ if count("not_executed") > 0 => (
                    "原因待核实",
                    "先核对已授权目录、当前分组、审批和调用参数。未执行不能证明能力缺失。".into(),
                ),
                Kind::Tool => ("工具建议", suggestion),
                Kind::Skill => ("Skill 建议", suggestion),
            })
        } else {
            None
        };
        if let Some((title, suggestion)) = section {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&format!("## {title}（待人工确认）\n\n{suggestion}\n\n阻塞汇报 {} 次，连续停滞最高 {} 批，失败 {} 次，未执行 {} 次。",count("blocked"),count("repeat"),count("failed"),count("not_executed")));
        }
    }
    Ok((!text.is_empty()).then_some(text))
}

/// 防止复盘模型把原话粘贴到持久文档。仅对本轮可见材料比对，语义改写仍需用户核实。
pub(super) struct CopyCheck<'a> {
    candidate: &'a str,
    parts: std::collections::HashSet<&'a [u8]>,
}
impl<'a> CopyCheck<'a> {
    pub(super) fn new(candidate: &'a str) -> Result<Self> {
        if candidate.len() > 16 * 1024 {
            return Err("策略候选过长".into());
        }
        Ok(Self {
            candidate,
            parts: candidate.as_bytes().windows(32).collect(),
        })
    }
    pub(super) fn matches(&self, value: &Value) -> bool {
        self.matches_field(value, value.is_string())
    }

    fn matches_field(&self, value: &Value, prose: bool) -> bool {
        match value {
            Value::String(raw) => {
                let s = raw.trim();
                // 短工具名、阶段和动作是通用词，只对正文或解析出的参数检查短语。
                (prose && s.len() >= 8 && self.candidate.contains(s))
                    || s.as_bytes().windows(32).any(|w| self.parts.contains(w))
                    || (prose
                        && s.starts_with(['{', '['])
                        && serde_json::from_str::<Value>(s)
                            .is_ok_and(|inner| self.matches_field(&inner, true)))
            }
            Value::Array(items) => items.iter().any(|v| self.matches_field(v, prose)),
            Value::Object(fields) => fields.iter().any(|(key, v)| {
                let is_text = matches!(
                    key.as_str(),
                    "input"
                        | "answer"
                        | "content"
                        | "output"
                        | "acceptance"
                        | "supplements"
                        | "message"
                        | "result"
                        | "summary"
                        | "reason"
                        | "expected"
                        | "check"
                        | "evidence"
                        | "progress"
                        | "next"
                        | "arguments"
                );
                self.matches_field(v, prose || is_text)
            }),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_copied_user_or_tool_text_in_candidates() {
        let snapshot = json!({"input":"private-input","supplements":["private-second"],"answer":"private-answer",
            "tools":[{"result":"abcdef-1234567890abcdefghijklmnopqrstuvwxyz-more"}]});
        for snippet in [
            "private-input",
            "private-answer",
            "private-second",
            "1234567890abcdefghijklmnopqrstuvw",
        ] {
            assert!(
                CopyCheck::new(&format!("remember {snippet}"))
                    .unwrap()
                    .matches(&snapshot)
            );
        }
        assert!(
            !CopyCheck::new("核验未完成时先复查")
                .unwrap()
                .matches(&snapshot)
        );
    }

    #[test]
    fn distinguishes_denial_uncertainty_and_missing_capability() {
        let reply = json!({"candidate":null,"gap":{"kind":"skill","suggestion":"把检查步骤整理为复核清单"}});
        assert!(candidate(&reply, &json!({"failed":1})).unwrap().is_none());
        let check = |stats| candidate(&reply, &stats).unwrap().unwrap();
        assert!(check(json!({"blocked":2})).contains("Skill 建议"));
        let denied = check(json!({"not_executed":2,"denied":1}));
        assert!(denied.contains("权限受限") && !denied.contains("整理为复核"));
        assert!(check(json!({"not_executed":2})).contains("原因待核实"));
        let tool = json!({"candidate":"保留已验证事实","gap":{"kind":"tool","suggestion":"补充结构化检查工具"}});
        let both = candidate(&tool, &json!({"repeat":2})).unwrap().unwrap();
        assert!(both.contains("工具建议") && both.contains("保留已验证事实"));
    }
}
