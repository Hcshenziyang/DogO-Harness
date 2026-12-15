//! 同一来源内解析依赖，先检查完整的拟议变更，再由宿主完成版本比较和写入。
use crate::SkillPlan;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_SKILLS: usize = 32;
pub type Index = BTreeMap<String, Source>;
pub struct Source {
    pub path: String,
    pub body: String,
}
impl Source {
    pub fn description(&self) -> String {
        self.body
            .lines()
            .take(20)
            .find_map(|l| l.strip_prefix("description:"))
            .or_else(|| self.body.lines().find_map(|line| line.strip_prefix("# ")))
            .unwrap_or("")
            .trim()
            .chars()
            .take(240)
            .collect()
    }
}

/// 受信宿主选择根目录，提供来源快照和带原文比对的提交操作。
pub trait Library {
    fn scan(&self) -> Result<Index, String>;
    fn new_path(&self, name: &str) -> String;
    fn commit(
        &self,
        path: String,
        before: Option<String>,
        after: Option<String>,
    ) -> Result<(), String>;
}

pub fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

fn version(body: &str) -> (&str, Vec<&str>) {
    let mut version = "";
    let mut deps = vec![];
    if let Some(header) = body
        .strip_prefix("---\n")
        .and_then(|b| b.split_once("\n---").map(|x| x.0))
    {
        for line in header.lines() {
            if let Some(value) = line.strip_prefix("version:") {
                version = value.trim().trim_matches(['\'', '"']);
            }
            if let Some(value) = line.strip_prefix("requires:") {
                deps = value
                    .trim()
                    .trim_matches(['[', ']'])
                    .split(',')
                    .map(|n| n.trim().trim_matches(['\'', '"']))
                    .filter(|n| !n.is_empty())
                    .collect();
            }
        }
    }
    (version, deps)
}

fn check<'a>(
    name: &'a str,
    sources: &'a Index,
    stack: &mut BTreeSet<&'a str>,
    ready: &mut BTreeSet<&'a str>,
    order: &mut Vec<&'a str>,
) -> Result<(), String> {
    if ready.contains(name) {
        return Ok(());
    }
    if !stack.insert(name) {
        return Err(format!("技能 {name} 存在循环依赖"));
    }
    let source = sources
        .get(name)
        .ok_or_else(|| format!("缺少或未授权依赖 {name}"))?;
    let (_, deps) = version(&source.body);
    for dep in deps {
        let (key, required) = dep.split_once('@').unwrap_or((dep, ""));
        if !valid(key) {
            return Err("依赖格式为 name 或 name@版本，多项用逗号分隔".into());
        }
        check(key, sources, stack, ready, order)?;
        if !required.is_empty() && version(&sources[key].body).0 != required {
            return Err(format!("依赖 {dep} 版本不符"));
        }
    }
    stack.remove(name);
    ready.insert(name);
    order.push(name);
    Ok(())
}

fn dependencies<'a>(name: &'a str, sources: &'a Index) -> Result<Vec<&'a str>, String> {
    let mut out = vec![];
    check(
        name,
        sources,
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
        &mut out,
    )?;
    Ok(out)
}

// 每轮模型请求各自快照。依赖只在同一来源、同一助手已获授权的集合内解析。
pub struct Available {
    pub description: String,
    pub body: Result<String, String>,
    pub dependencies: BTreeSet<String>,
    pub workflow: Option<Result<SkillPlan, String>>,
}

impl Available {
    /// 合并进正文的所有依赖必须同时获准，发现和实际加载时都需要检查。
    pub fn permitted_by(&self, name: &str, allowed: impl Fn(&str) -> bool) -> bool {
        allowed(name) && self.dependencies.iter().all(|dep| allowed(dep))
    }
}

// The scheduler owns the graph. Keep it out of model instructions and ignore
// examples nested in Markdown fences (e.g. a guide to authoring a workflow).
fn split_workflow(text: &str) -> Result<Option<(&str, &str, &str)>, String> {
    let mut lines = text.split_inclusive('\n');
    let mut position = 0;
    let mut block = None;
    while let Some(line) = lines.next() {
        let start = position;
        position += line.len();
        let opening = line.trim_start_matches(' ');
        let Some(marker @ ('~' | '`')) = opening.chars().next() else {
            continue;
        };
        let width = opening.chars().take_while(|c| *c == marker).count();
        if width < 3 || line.len() - opening.len() > 3 {
            continue;
        }
        let executable = line.trim_end() == "```dogo-workflow";
        if executable && block.is_some() {
            return Err("同一技能只能定义一个协作流程".into());
        }
        let content = position;
        let mut closed = false;
        for row in lines.by_ref() {
            let end = position;
            position += row.len();
            let closing = row.trim_start_matches(' ');
            if row.len() - closing.len() <= 3
                && closing.trim_end().len() >= width
                && closing.trim_end().chars().all(|c| c == marker)
            {
                if executable {
                    block = Some((&text[..start], &text[content..end], &text[position..]));
                }
                closed = true;
                break;
            }
        }
        if executable && !closed {
            return Err("dogo-workflow 代码块未结束".into());
        }
    }
    Ok(block)
}

pub fn workflow(text: &str) -> Option<Result<SkillPlan, String>> {
    split_workflow(text).transpose().map(|block| {
        let (_, json, _) = block?;
        serde_json::from_str(json)
            .map_err(|e| format!("流程 JSON 无效 · {e}"))
            .and_then(SkillPlan::from_skill)
    })
}

fn kind(text: &str, flow: bool) -> &'static str {
    if flow {
        "workflow"
    } else if text
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---"))
        .is_some_and(|(header, _)| header.lines().any(|s| s.trim() == "kind: role"))
    {
        "role"
    } else {
        "skill"
    }
}

/// 对本次授权范围内的技能做依赖检查。同名技能仅能引用同来源的依赖。
pub fn discover(
    mut sources: Index,
    prefix: &str,
    allowed: impl Fn(&str) -> bool,
) -> BTreeMap<String, Available> {
    let mut found = BTreeMap::new();
    sources.retain(|name, _| allowed(&format!("{prefix}{name}")));
    for (name, source) in &sources {
        if let Ok(order) = dependencies(name, &sources) {
            let dependencies = order.iter().map(|n| format!("{prefix}{n}")).collect();
            let workflow = workflow(&source.body);
            let body = resolve(&sources, name, order);
            found.insert(
                format!("{prefix}{name}"),
                Available {
                    description: source.description(),
                    body,
                    dependencies,
                    workflow,
                },
            );
        }
    }
    found
}

fn resolve(sources: &Index, name: &str, order: Vec<&str>) -> Result<String, String> {
    let mut result = String::new();
    for key in order {
        if key != name {
            result.push_str(&format!("依赖 {key}\n"))
        }
        let body = &sources[key].body;
        if let Some((before, _, after)) = split_workflow(body)? {
            result.push_str(before);
            result.push_str(after);
        } else {
            result.push_str(body);
        }
        if key != name {
            result.push('\n')
        }
        if result.len() > 65536 {
            return Err("技能及依赖超过 64 KiB".into());
        }
    }
    Ok(result)
}

fn revision(text: &str) -> String {
    format!(
        "{:?}",
        ring::digest::digest(&ring::digest::SHA256, text.as_bytes())
    )
}

pub fn catalog(library: &impl Library, selected: Option<&str>) -> Result<Value, String> {
    let sources = library.scan()?;
    let mut list = vec![];
    for (name, source) in &sources {
        let text = &source.body;
        let (version, deps) = version(text);
        let flow = workflow(text);
        let kind = kind(text, flow.is_some());
        let issue = dependencies(name, &sources)
            .err()
            .or_else(|| flow.and_then(Result::err));
        let mut item = json!({"name":name,"kind":kind,"path":source.path,"description":source.description(),"version":version,"requires":deps,
                "revision":revision(text),"issue":issue});
        if selected == Some(name) {
            item["body"] = json!(text)
        }
        list.push(item);
    }
    Ok(json!({"skills":list}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    name: String,
    revision: Option<String>,
    body: Option<String>,
    action: String,
}

pub fn change(library: &impl Library, input: Change) -> Result<Value, String> {
    static INSTALL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = INSTALL.lock().unwrap();
    let Change {
        name,
        revision: expected,
        body,
        action,
    } = input;
    if !valid(&name) {
        return Err("技能名称只允许英文字母、数字、短横线和下划线".into());
    }
    let mut sources = library.scan()?;
    let before = sources.get(&name).map(|s| s.body.clone());
    if before.as_deref().map(revision) != expected {
        return Err("技能已经变更，请重新读取".into());
    }
    let path = sources
        .get(&name)
        .map(|s| s.path.clone())
        .unwrap_or_else(|| library.new_path(&name));
    let valid_before = sources
        .keys()
        .filter(|k| dependencies(k, &sources).is_ok())
        .cloned()
        .collect::<Vec<_>>();
    let after = match action.as_str() {
        "install" if before.is_none() && sources.len() < MAX_SKILLS => body,
        "update" if before.is_some() => body,
        "remove" if before.is_some() => None,
        _ => return Err(format!("技能已存在、未安装或超过 {MAX_SKILLS} 个技能上限")),
    };
    if let Some(text) = &after {
        if text.trim().is_empty() || text.len() > 65536 || text.contains('\0') {
            return Err("技能正文需为非空 UTF-8 文本，最多 64 KiB".into());
        }
        let text = text.replace("\r\n", "\n");
        if let Some(plan) = workflow(&text) {
            plan?;
        }
        sources.insert(
            name.clone(),
            Source {
                path: path.clone(),
                body: text,
            },
        );
        dependencies(&name, &sources)?;
    } else if action == "remove" {
        sources.remove(&name);
    } else {
        return Err("需要提供 SKILL.md 正文".into());
    }
    for key in valid_before {
        if key != name {
            dependencies(&key, &sources).map_err(|e| format!("会影响技能 {key}，{e}"))?;
        }
    }
    library.commit(path, before, sources.get(&name).map(|s| s.body.clone()))?;
    catalog(library, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn examples_do_not_execute_and_malformed_plans_fail_closed() {
        let block = "```dogo-workflow\n{}\n```\n";
        for fence in ["````", "~~~"] {
            assert!(workflow(&format!("{fence}md\n{block}{fence}\n")).is_none());
        }
        assert!(workflow(&format!("    {block}")).is_none());
        assert!(workflow(block).unwrap().is_err());
        assert!(
            workflow(&format!("{block}{block}"))
                .unwrap()
                .err()
                .unwrap()
                .contains("一个")
        );
        assert!(
            workflow("```dogo-workflow\n{}")
                .unwrap()
                .err()
                .unwrap()
                .contains("未结束")
        );
    }
}
