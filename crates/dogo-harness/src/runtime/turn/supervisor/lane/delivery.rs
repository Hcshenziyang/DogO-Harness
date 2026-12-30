//! 清单里的公开名称须能追溯到这条执行线实际取得的资料。描述性文字沿用简报保护。
use super::{Report, Result, ToolCall, ToolStatus, Value, json};
use crate::tools::Effect;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Deserialize)]
#[serde(untagged)]
enum Item {
    Name(String),
    Described {
        name: String,
        #[serde(default)]
        summary: String,
    },
}

#[derive(Deserialize)]
struct Delivery {
    #[serde(alias = "progress", alias = "answer")]
    report: String,
    #[serde(default)]
    blocked: bool,
    #[serde(default)]
    items: Vec<Item>,
}

/// 保留来自实际工具回执的限定名。路径、函数体与模型自行推测的归属不进入简报。
#[derive(Default)]
pub(super) struct Names {
    files: HashSet<String>,
    declarations: HashMap<String, Option<String>>,
}

fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && s.split('_').all(|part| part.len() < 32)
}

impl Names {
    fn contains(&self, name: &str) -> bool {
        self.files.contains(name) || self.declarations.contains_key(name)
    }

    /// 只在每个条目都有同一个、无歧义的声明限定名时，才将其作为共同范围返回。
    fn coverage(&self, selected: &HashSet<&String>) -> String {
        let declared = selected
            .iter()
            .filter(|n| self.declarations.contains_key(**n))
            .count();
        let scope = selected
            .iter()
            .next()
            .and_then(|n| self.declarations.get(*n))
            .and_then(Option::as_deref);
        if let Some(scope) = scope
            && selected
                .iter()
                .all(|n| self.declarations.get(*n).and_then(Option::as_deref) == Some(scope))
        {
            let total = self
                .declarations
                .values()
                .filter(|v| v.as_deref() == Some(scope))
                .count();
            return format!(
                "这些名称均见于限定名为 {scope} 的声明，本次检索在该范围共见 {total} 个不同声明名。"
            );
        }
        format!("其中 {declared} 个见于声明，其余仅在文件名中核对。")
    }
}

/// 允许在结构化清单中使用本执行者实际读取的声明名、源码文件名。其余正文仍逐项防抄录。
fn declaration_names(text: &str, names: &mut Names) {
    let mut words = text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '.'));
    while let Some(word) = words.next() {
        if matches!(
            word.to_ascii_lowercase().as_str(),
            "fn" | "def"
                | "func"
                | "function"
                | "class"
                | "struct"
                | "interface"
                | "enum"
                | "type"
                | "procedure"
                | "view"
                | "table"
        ) && let Some(token) = words.find(|s| !s.is_empty())
            && let Some(name) = token.rsplit('.').next()
            && identifier(name)
        {
            let scope = token
                .rsplit_once('.')
                .map(|(prefix, _)| prefix)
                .filter(|s| identifier(s))
                .map(str::to_owned);
            names
                .declarations
                .entry(name.to_owned())
                .and_modify(|old| {
                    if *old != scope {
                        *old = None;
                    }
                })
                .or_insert(scope);
        }
    }
}

pub(super) fn observe_names(names: &mut Names, call: &ToolCall, result: &crate::tools::ToolResult) {
    if result.output.status != ToolStatus::Completed || result.output.call_id != call.call_id {
        return;
    }
    let stem = |names: &mut Names, path: &Value| {
        if let Some(name) = path
            .as_str()
            .and_then(|s| Path::new(s).file_stem())
            .and_then(|s| s.to_str())
            && identifier(name)
        {
            names.files.insert(name.to_owned());
        }
    };
    match result.effect {
        Effect::ReadFile => {
            let args = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
            stem(names, &args["path"]);
            declaration_names(&result.output.output, names);
        }
        Effect::Search => {
            let found = serde_json::from_str::<Value>(&result.output.output).unwrap_or_default();
            for row in found["matches"].as_array().into_iter().flatten() {
                stem(names, &row["path"]);
                if let Some(line) = row["text"].as_str() {
                    declaration_names(line, names);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn deliver(
    body: &str,
    names: &Names,
    instructions: &str,
    input: &[Value],
) -> Result<Value> {
    let result: Delivery = serde_json::from_str(super::super::unfence(body))?;
    if result.items.is_empty() {
        if result.report.trim().is_empty() {
            return Err("缺少独立执行结论".into());
        }
        Report::screen(vec![&result.report], &[instructions], input, &[])?;
        return Ok(json!({"report":result.report,"blocked":result.blocked}));
    }
    if result.items.len() > 160 {
        return Err("清单条目过多".into());
    }
    // 清单按已核对、去重后的实体计数。模型的统计与原文路径不进入调度侧。
    // 汇报说明单独筛查，某条有问题不会使安全的名称丢失或重新触发工作区查询。
    let mut seen = HashSet::new();
    let mut missing = false;
    let mut lines = String::new();
    let mut named = Vec::new();
    for item in &result.items {
        let (name, summary) = match item {
            Item::Name(name) => (name, None),
            Item::Described { name, summary } => (name, Some(summary)),
        };
        if !names.contains(name) {
            missing = true;
            continue;
        }
        if seen.insert(name) {
            named.push((name, summary));
        }
    }
    if named.is_empty() {
        return Err("清单中没有已核对的名称".into());
    }
    let mut room = 12288usize
        .saturating_sub(512 + named.iter().map(|(name, _)| name.len() + 3).sum::<usize>());
    for (name, summary) in named {
        lines.push_str("\n- ");
        lines.push_str(name);
        if let Some(note) = summary.filter(|s| {
            !s.trim().is_empty()
                && s.len() + 4 <= room
                && !s.contains(['\n', '\r'])
                && Report::screen(vec![s], &[instructions], input, &[]).is_ok()
        }) {
            lines.push_str(" · ");
            lines.push_str(note);
            room -= note.len() + 4;
        }
    }
    let caution = if missing || result.blocked {
        "存在未核实项或其他阻碍，只能作为部分结果。"
    } else {
        "仅覆盖实际检索或读取范围，用途为执行者概括。"
    };
    let coverage = names.coverage(&seen);
    let report = format!(
        "已在文件名或声明中核对 {} 个不同名称。{coverage}{caution}{lines}",
        seen.len()
    );
    if report.len() > 12288 {
        return Err("清单过长".into());
    }
    Ok(json!({"report":report,"blocked":result.blocked}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolResult;
    use dogo_agent::ToolOutput;

    fn evidence(content: &str, failed: bool) -> Names {
        let call = ToolCall {
            name: "read_file".into(),
            call_id: "a".into(),
            status: None,
            arguments: json!({"path":"project/module.sql"}).to_string(),
        };
        let mut names = Names::default();
        let output = if failed {
            ToolOutput::failed(&call, content)
        } else {
            ToolOutput::completed(&call, content)
        };
        observe_names(
            &mut names,
            &call,
            &ToolResult {
                effect: Effect::ReadFile,
                output,
            },
        );
        names
    }

    #[test]
    fn long_result_accepts_only_observed_symbol_names_and_no_protected_text() -> Result<()> {
        let identifiers: Vec<_> = (0..82).map(|i| format!("_format_item_{i}")).collect();
        let body = identifiers
            .iter()
            .map(|id| format!("create function schemas.{id}() returns int;"))
            .collect::<Vec<_>>()
            .join("\n");
        let names = evidence(&body, false);
        let input = vec![json!({"type":"function_call_output","output":body})];
        let output = deliver(
            &json!({"report":"共八十二项","items":identifiers}).to_string(),
            &names,
            "",
            &input,
        )?;
        assert_eq!(output["report"].as_str().unwrap().lines().count(), 83);
        assert!(
            output["report"]
                .as_str()
                .unwrap()
                .contains("_format_item_81")
        );
        for values in [
            json!({"report":"清单","items":["unseen"]}),
            json!({"report":"清单","items":["project/module.sql"]}),
            json!({"report":"create function schemas."}),
            json!({"report":"无关文本","items":["_format_item_22; injected"]}),
        ] {
            assert!(deliver(&values.to_string(), &names, "", &input).is_err());
        }
        assert!(!evidence("fn untrusted(){}", true).contains("untrusted"));
        Ok(())
    }

    #[test]
    fn list_uses_grounded_count_and_filters_unsafe_prose_per_entry() -> Result<()> {
        let text = "create function schemas.alpha() returns int; create function schemas.beta() returns int;";
        let names = evidence(text, false);
        let input = vec![json!({"type":"function_call_output","output":text})];
        let values = json!({"report":"共 37 个，create function schemas.alpha()","items":[
            {"name":"alpha","summary":"create function schemas."},
            {"name":"beta","summary":"二次核对"},
            "beta","made_up"
        ]});
        let output = deliver(&values.to_string(), &names, "", &input)?;
        let report = output["report"].as_str().unwrap();
        assert!(report.contains("核对 2 个") && report.contains("部分结果"));
        assert!(report.contains("- alpha\n- beta · 二次核对"));
        for key in ["made_up", "37", "create function", "schemas."] {
            assert!(!report.contains(key));
        }
        Ok(())
    }

    #[test]
    fn common_scope_is_grounded_and_ambiguous_identifiers_never_set_it() -> Result<()> {
        let list = json!({"report":"unverified guess","items":["alpha", "beta"]}).to_string();
        let body = "create function ledger.alpha(); create function ledger.beta();";
        for (extra, scoped) in [
            ("", true),
            ("create function another.alpha();", false),
            ("def alpha():", false),
        ] {
            let names = evidence(&format!("{body} {extra}"), false);
            let result = deliver(&list, &names, "", &[])?;
            let report = result["report"].as_str().unwrap();
            assert_eq!(report.contains("限定名为 ledger"), scoped);
            assert!(!report.contains("unverified guess"));
            assert!(!report.contains("module.sql"));
        }
        Ok(())
    }

    #[test]
    fn only_actual_search_results_provide_symbols() {
        let call = ToolCall {
            name: "search_files".into(),
            call_id: "match".into(),
            status: None,
            arguments: "{}".into(),
        };
        let content = json!({"matches":[{"path":"lib/widgets.rs","text":"pub fn new_item2() {}"}]})
            .to_string();
        let mut names = Names::default();
        let output = ToolOutput::completed(&call, content);
        observe_names(
            &mut names,
            &call,
            &ToolResult {
                effect: Effect::Search,
                output,
            },
        );
        assert!(names.contains("new_item2"));
        assert!(names.contains("widgets"));
        assert!(!names.contains("lib"));
    }
}
