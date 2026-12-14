//! Local SKILL.md lifecycle. Dependency checks never execute package or shell commands.
use super::{Delta, RunCancellation, files};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Index = BTreeMap<String, (String, String)>;

fn valid(name: &str) -> bool {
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

fn load(root: &str, index: &Index) -> BTreeMap<String, String> {
    index
        .iter()
        .filter_map(|(k, (p, _))| files::read(root, p).ok().map(|v| (k.clone(), v)))
        .collect()
}

fn check<'a>(
    name: &'a str,
    bodies: &'a BTreeMap<String, String>,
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
    let body = bodies
        .get(name)
        .ok_or_else(|| format!("缺少或未授权依赖 {name}"))?;
    let (_, deps) = version(body);
    for dep in deps {
        let (key, required) = dep.split_once('@').unwrap_or((dep, ""));
        if !valid(key) {
            return Err("依赖格式为 name 或 name@版本，多项用逗号分隔".into());
        }
        check(key, bodies, stack, ready, order)?;
        if !required.is_empty() && version(&bodies[key]).0 != required {
            return Err(format!("依赖 {dep} 版本不符"));
        }
    }
    stack.remove(name);
    ready.insert(name);
    order.push(name);
    Ok(())
}

fn dependencies<'a>(
    name: &'a str,
    bodies: &'a BTreeMap<String, String>,
) -> Result<Vec<&'a str>, String> {
    let mut out = vec![];
    check(
        name,
        bodies,
        &mut BTreeSet::new(),
        &mut BTreeSet::new(),
        &mut out,
    )?;
    Ok(out)
}

pub(super) fn filter(root: &str, index: &mut Index) {
    let content = load(root, index);
    index.retain(|k, _| dependencies(k, &content).is_ok());
}

pub(super) fn resolve(root: &str, index: &Index, name: &str) -> Result<String, String> {
    let bodies = load(root, index);
    let mut result = String::new();
    for key in dependencies(name, &bodies)? {
        if key != name {
            result.push_str(&format!("依赖 {key}\n"))
        }
        result.push_str(&bodies[key]);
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

pub(crate) fn catalog(root: &str, selected: Option<&str>) -> Result<Value, String> {
    let index = files::skills(root).map_err(|e| e.to_string())?;
    let bodies = load(root, &index);
    let mut list = vec![];
    for (name, (path, description)) in &index {
        if let Some(text) = bodies.get(name) {
            let (version, deps) = version(text);
            let mut item = json!({"name":name,"path":path,"description":description,"version":version,"requires":deps,
                "revision":revision(text),"issue":dependencies(name,&bodies).err()});
            if selected == Some(name) {
                item["body"] = json!(text)
            }
            list.push(item);
        }
    }
    Ok(json!({"skills":list}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Change {
    name: String,
    revision: Option<String>,
    body: Option<String>,
    action: String,
}

pub(crate) fn change(root: &str, input: Change) -> Result<Value, String> {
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
    let index = files::skills(root).map_err(|e| e.to_string())?;
    let mut bodies = load(root, &index);
    let before = bodies.get(&name).cloned();
    if before.as_deref().map(revision) != expected {
        return Err("技能已经变更，请重新读取".into());
    }
    let path = index
        .get(&name)
        .map(|(p, _)| p.clone())
        .unwrap_or_else(|| format!(".agents/skills/{name}/SKILL.md"));
    let valid_before = bodies
        .keys()
        .filter(|k| dependencies(k, &bodies).is_ok())
        .cloned()
        .collect::<Vec<_>>();
    let after = match action.as_str() {
        "install" if before.is_none() && index.len() < 32 => body,
        "update" if before.is_some() => body,
        "remove" if before.is_some() => None,
        _ => return Err("技能已存在、未安装或超过 32 个技能上限".into()),
    };
    if let Some(text) = &after {
        if text.trim().is_empty() || text.len() > 65536 || text.contains('\0') {
            return Err("技能正文需为非空 UTF-8 文本，最多 64 KiB".into());
        }
        let text = text.replace("\r\n", "\n");
        bodies.insert(name.clone(), text);
        dependencies(&name, &bodies)?;
    } else if action == "remove" {
        bodies.remove(&name);
    } else {
        return Err("需要提供 SKILL.md 正文".into());
    }
    for key in valid_before {
        if key != name {
            dependencies(&key, &bodies).map_err(|e| format!("会影响技能 {key}，{e}"))?;
        }
    }
    let edit = Delta {
        path,
        before,
        after: bodies.get(&name).cloned(),
    };
    files::apply_changes(
        root,
        &[edit],
        &RunCancellation::default(),
        || Ok(()),
        || Ok(()),
    )?;
    catalog(root, None)
}
