//! Local SKILL.md lifecycle. Dependency checks never execute package or shell commands.
use super::{Delta, Preferences, RunCancellation, SkillMode, files};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
    time::Duration,
};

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

// 仅桌面私有管道允许管理全局技能。目录由宿主指定，模型和请求均不能传入根路径。
#[derive(Clone)]
pub(crate) struct Library {
    root: String,
    bases: &'static [&'static str],
}
impl Library {
    pub(crate) fn project(root: String) -> Self {
        Self {
            root,
            bases: &[".agents/skills", ".skills"],
        }
    }

    pub(crate) fn global() -> Result<Self, String> {
        if std::env::args().nth(1).as_deref() != Some("--stdio") {
            return Err("全局技能仅供桌面客户端使用".into());
        }
        let root = std::env::current_dir()
            .map_err(|e| e.to_string())?
            .into_os_string()
            .into_string()
            .map_err(|_| "数据目录路径无效")?;
        Ok(Self {
            root,
            bases: &["skills"],
        })
    }
    fn scan(&self) -> Result<(Index, BTreeMap<String, String>), String> {
        let library = self.clone();
        let read = move || {
            let index = files::skills(&library.root, library.bases).map_err(|e| e.to_string())?;
            let bodies = load(&library.root, &index);
            Ok((index, bodies))
        };
        if self.bases == ["skills"] {
            // 全局目录与数据库同处应用数据目录，不应消耗项目扫描的配额。
            return read();
        }
        project_scan(Duration::from_secs(2), read)
    }
}

// 系统授权弹窗或离线卷可能让 openat 长时间不返回。不能让只读扫描占住串行
// stdio 管道，也不能在退出时等待这个系统调用。超时后丢弃结果，线程结束才归还配额。
fn project_scan<T: Send + 'static>(
    timeout: Duration,
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let slot = SLOTS
        .try_acquire()
        .map_err(|_| "项目技能扫描繁忙，请稍后刷新")?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("skill-scan".into())
        .spawn(move || {
            let _slot = slot;
            let _ = tx.send(read());
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(timeout).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => "项目技能读取超时，请检查目录访问权限后刷新",
        mpsc::RecvTimeoutError::Disconnected => "项目技能扫描意外结束",
    })?
}

// 每轮模型请求各自快照。依赖只在同一来源、同一助手已获授权的集合内解析。
pub(super) struct Available {
    pub description: String,
    pub body: Result<String, String>,
}
pub(super) fn discover(project: Option<&str>, prefs: &Preferences) -> BTreeMap<String, Available> {
    let mut found = BTreeMap::new();
    if prefs.skill_mode == SkillMode::Off {
        return found;
    }
    let mut add = |library: Library, prefix: &str| {
        let Ok((mut index, mut bodies)) = library.scan() else {
            return;
        };
        index.retain(|name, _| {
            (prefix.is_empty() && prefs.skill_mode == SkillMode::Auto)
                || prefs.skills.contains(&format!("{prefix}{name}"))
        });
        bodies.retain(|name, _| index.contains_key(name));
        for (name, (_, description)) in index {
            if let Ok(order) = dependencies(&name, &bodies) {
                let body = resolve(&bodies, &name, order);
                found.insert(format!("{prefix}{name}"), Available { description, body });
            }
        }
    };
    if let Some(root) = project {
        add(Library::project(root.to_owned()), "");
    }
    if prefs.skills.iter().any(|s| s.starts_with("global/"))
        && let Ok(global) = Library::global()
    {
        add(global, "global/");
    }
    found
}

fn resolve(
    bodies: &BTreeMap<String, String>,
    name: &str,
    order: Vec<&str>,
) -> Result<String, String> {
    let mut result = String::new();
    for key in order {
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

pub(crate) fn catalog(library: &Library, selected: Option<&str>) -> Result<Value, String> {
    let (index, bodies) = library.scan()?;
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

pub(crate) fn change(library: &Library, input: Change) -> Result<Value, String> {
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
    let root = &library.root;
    let (index, mut bodies) = library.scan()?;
    let before = bodies.get(&name).cloned();
    if before.as_deref().map(revision) != expected {
        return Err("技能已经变更，请重新读取".into());
    }
    let path = index
        .get(&name)
        .map(|(p, _)| p.clone())
        .unwrap_or_else(|| format!("{}/{name}/SKILL.md", library.bases[0]));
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
    catalog(library, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_project_does_not_hold_the_next_scan() {
        let (release, waiting) = mpsc::channel::<()>();
        let failed = project_scan(Duration::from_millis(20), move || {
            let _ = waiting.recv();
            Ok(())
        });
        assert!(failed.unwrap_err().contains("超时"));
        assert_eq!(project_scan(Duration::from_secs(2), || Ok(42)).unwrap(), 42);
        drop(release);
    }
}
