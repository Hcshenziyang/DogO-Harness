//! Local SKILL.md lifecycle. Dependency checks never execute package or shell commands.
use super::{Delta, Preferences, RunCancellation, SkillMode, files};
use crate::agent::SkillPlan;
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
pub(crate) struct Available {
    pub description: String,
    pub body: Result<String, String>,
    pub dependencies: BTreeSet<String>,
    pub workflow: Option<Result<SkillPlan, String>>,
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

fn workflow(text: &str) -> Option<Result<SkillPlan, String>> {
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
                let dependencies = order.iter().map(|n| format!("{prefix}{n}")).collect();
                let workflow = workflow(&bodies[&name]);
                let body = resolve(&bodies, &name, order);
                found.insert(
                    format!("{prefix}{name}"),
                    Available {
                        description,
                        body,
                        dependencies,
                        workflow,
                    },
                );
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
        let body = &bodies[key];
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

pub(crate) fn catalog(library: &Library, selected: Option<&str>) -> Result<Value, String> {
    let (index, bodies) = library.scan()?;
    let mut list = vec![];
    for (name, (path, description)) in &index {
        if let Some(text) = bodies.get(name) {
            let (version, deps) = version(text);
            let flow = workflow(text);
            let kind = kind(text, flow.is_some());
            let issue = dependencies(name, &bodies)
                .err()
                .or_else(|| flow.and_then(Result::err));
            let mut item = json!({"name":name,"kind":kind,"path":path,"description":description,"version":version,"requires":deps,
                "revision":revision(text),"issue":issue});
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
        if let Some(plan) = workflow(&text) {
            plan?;
        }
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
    fn bundled_chapter_is_a_plan_with_parallel_reviews_and_separate_instructions() {
        let source = include_str!("../../web/public/templates/novel-chapter/SKILL.md");
        let flow = workflow(&source.replace('\n', "\r\n")).unwrap().unwrap();
        let stages = flow.resolve(&[]).unwrap();
        assert_eq!(stages.len(), 8);
        let graph = crate::agent::Stage::graph(&stages).unwrap();
        assert_eq!(graph[6], graph[7]);
        assert!(graph[6].contains(&5));
        let body = |n| format!("# 标题\n{}。42 abc", "字".repeat(n));
        for (stage, min) in stages[2..6].iter().zip([1000, 2000, 3150, 3000]) {
            let check = stage.check.as_ref().unwrap().for_handoff();
            assert!(check.evaluate(&body(min), None).is_ok());
            assert!(check.evaluate(&body(min - 1), None).is_err());
        }
        assert!(
            stages[4]
                .check
                .as_ref()
                .unwrap()
                .evaluate(&body(3000), None)
                .is_ok()
        );
        let final_check = stages[5].check.as_ref().unwrap();
        assert!(final_check.evaluate(&body(3500), None).is_ok());
        assert!(final_check.evaluate(&body(3501), None).is_err());
        assert!(final_check.evaluate(&"字".repeat(3000), None).is_err());
        assert_eq!(final_check.review_revisions, 2);
        let bodies = BTreeMap::from([("chapter".to_owned(), source.into())]);
        let instructions = resolve(&bodies, "chapter", vec!["chapter"]).unwrap();
        assert!(instructions.contains("核心助手负责最后核对"));
        assert!(!instructions.contains("dogo-workflow"));
    }

    #[test]
    fn bundled_revision_preserves_two_independent_reviewers() {
        let source = include_str!("../../web/public/templates/novel-revise/SKILL.md");
        let stages = workflow(source).unwrap().unwrap().resolve(&[]).unwrap();
        assert_eq!(
            crate::agent::Stage::graph(&stages).unwrap(),
            [vec![], vec![0], vec![0]]
        );
        assert!(!stages[0].read_only);
        let check = stages[0].check.as_ref().unwrap();
        assert_eq!(check.path, "正文.md");
        assert!(
            check
                .evaluate(&format!("# 文档\n{}", "甲".repeat(3000)), None)
                .is_ok()
        );
        assert!(
            check
                .evaluate(&format!("# 文档\n{}", "甲".repeat(2999)), None)
                .is_err()
        );
        let input = format!("# 文档\n{}", "甲".repeat(3000));
        assert!(check.evaluate(&input, Some(&input)).is_err());
        assert_eq!(check.review_revisions, 2);
        for stage in &stages[1..] {
            assert!(stage.read_only && stage.temporary.as_ref().unwrap().independent_review);
        }
    }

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
