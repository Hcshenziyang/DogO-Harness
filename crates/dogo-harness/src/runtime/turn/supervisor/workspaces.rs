//! 同一运行内由调度 Agent 管理的文件视图。模型只持有逻辑编号，临时根目录永不出现在参数中。
//! 对共享目录的发布与工作区内的暂存分离，只有显式合并才能改变原文件。
use super::{PermissionMode, Result, TurnRunner, Value, json};
use crate::{
    events::step_log::StepLog,
    store::StepKind,
    tools::{Isolation, TurnTools},
    workspace::{self, Delta, Workspace},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::tools::workspace_source as source;
mod tools;
pub(super) use tools::{GUIDE, definitions, kind_schema, operation};

const SHARED: &str = "shared";
const MISSING: &str = "工作区不可用或已经释放，请查询本轮 workspaces";
type Changes = BTreeMap<String, Delta>;
type Entries = BTreeMap<String, Entry>;

#[derive(Default)]
pub(in crate::runtime) struct Registry {
    entries: Mutex<Entries>,
    // 仅复用相邻调度请求的摘要。显式查询和执行授权不从缓存读取。
    summaries: Mutex<BTreeMap<i64, GitSummary>>,
}

struct GitSummary {
    root: String,
    revision: i64,
    checked: Instant,
    value: Value,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Snapshot,
    Isolated,
    Worktree,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    kind: Kind,
    source_id: Option<String>,
    revision: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Clone)]
struct Input {
    space: Arc<Isolation>,
    upstream: bool,
}

struct Entry {
    spec: Spec,
    // 派生副本继续受真实来源的绑定和工具策略约束。
    origin: Option<Workspace>,
    root: Arc<Isolation>,
    commit: Option<String>,
    skipped: usize,
    count: usize,
    changes: Changes,
    inputs: Vec<Input>,
    // 分批合并后仅在同一目标仍为本次发布的版本时承认旧依赖。
    published: BTreeMap<String, Changes>,
}

impl Entry {
    fn view(&self, id: &str) -> Value {
        json!({"id":id,"kind":self.spec.kind,"source_id":self.spec.source_id.as_deref().unwrap_or(SHARED),
            "commit":self.commit,"paths":self.spec.paths,"skipped":self.skipped,"files":self.count,
            "staged":self.changes.len(),"active":Arc::strong_count(&self.root)-1})
    }
    fn idle(&self, discard: bool) -> Result<()> {
        if Arc::strong_count(&self.root) != 1 {
            return Err("仍有执行者正在使用工作区".into());
        }
        if !discard && !self.changes.is_empty() {
            return Err("有未合并的修改，如确认丢弃请指定 discard=true".into());
        }
        Ok(())
    }
    fn record(&mut self, changes: &[Delta]) {
        for d in changes {
            if d.before.is_none() {
                self.count += 1;
            }
            let entry = self
                .changes
                .entry(d.path.clone())
                .or_insert_with(|| d.clone());
            entry.after.clone_from(&d.after);
            if entry.before == entry.after {
                self.changes.remove(&d.path);
            }
        }
        if self.changes.is_empty() {
            self.inputs.clear();
            self.published.clear()
        }
    }
    fn accepts(&self, changes: &[Delta]) -> Result<()> {
        if self.spec.kind == Kind::Snapshot
            || changes
                .iter()
                .any(|d| !source::in_scope(&self.spec.paths, &d.path))
        {
            return Err("只读快照或变更超出工作区范围".into());
        }
        if self.changes.len() + changes.len() > 512 || self.inputs.len() >= 64 {
            return Err("暂存容量不足，请先核对已有变更".into());
        }
        Ok(())
    }
}

/// 每个执行者单独持有一份租用凭据，工作区正在使用时不能刷新或删除。
pub(super) struct Lease {
    id: String,
    mounted: Option<Arc<Isolation>>,
    kind: Option<Kind>,
    origin: Option<Workspace>,
    paths: Vec<String>,
}
impl Lease {
    pub(super) fn kind(&self) -> Value {
        self.kind.map(|kind| json!(kind)).unwrap_or_else(|| {
            if self.origin.is_some() {
                json!("project")
            } else {
                json!(SHARED)
            }
        })
    }
    pub(super) fn root<'a>(&'a self, runner: &'a TurnRunner<'_>) -> &'a str {
        self.mounted
            .as_ref()
            .map(|s| s.root.as_str())
            .or_else(|| self.origin.as_ref().map(|w| w.root.as_str()))
            .or_else(|| runner.workspace.as_ref().map(|w| w.root.as_str()))
            .unwrap_or("")
    }
    pub(super) fn overlay(&self) -> Result<Isolation> {
        let overlay = if let Some(base) = &self.mounted {
            Isolation::from_source_paths(&base.root, self.paths.clone())?
        } else {
            Isolation::new()?
        };
        Ok(overlay.with_origin(self.origin.clone()))
    }

    pub(super) fn authorized(&self, tools: &TurnTools) -> bool {
        self.origin
            .as_ref()
            .is_none_or(|origin| tools.can_read_workspace(origin))
    }
    pub(super) fn observe(
        &self,
        runner: &TurnRunner<'_>,
        tools: &TurnTools,
        space: &Isolation,
        result: &mut Value,
    ) -> Result<()> {
        if !self.authorized(tools) || (space.observed_workspace() && !tools.authorize_observation())
        {
            return Err("读取权限已经变化".into());
        }
        let drift = space.drift(self.root(runner), &runner.cancel);
        if runner.cancel.is_cancelled()
            || !self.authorized(tools)
            || (space.observed_workspace() && !tools.authorize_observation())
        {
            return Err("读取已撤销".into());
        }
        result["workspace_id"] = json!(self.id);
        result["freshness"] = json!(if drift["changed"] == true {
            "changed"
        } else if self.mounted.is_some() {
            "snapshot"
        } else {
            "current"
        });
        if drift["changed"] == true {
            result["drift"] = drift;
        }
        Ok(())
    }
}

fn original<'a>(runner: &'a TurnRunner<'_>) -> Result<&'a str> {
    Ok(&runner
        .workspace
        .as_ref()
        .ok_or("当前任务未挂载工作目录")?
        .root)
}

/// 项目目录只能按项目已绑定的数字 ID 选择，不接受路径，不扫描兄弟目录。
fn project_workspace(runner: &TurnRunner<'_>, id: &str) -> Result<Workspace> {
    let project = runner.project_id.ok_or(MISSING)?;
    let info = runner.store.info(runner.conversation_id)?;
    if info.project_id != Some(project)
        || !runner.store.tool_policy(info.default_agent_id)?.read_file
    {
        return Err(MISSING.into());
    }
    let space = runner
        .store
        .available_workspaces(Some(project))?
        .into_iter()
        .find(|space| format!("project:{}", space.id) == id)
        .ok_or(MISSING)?;
    workspace::document_directory(&space.root, "").map_err(|_| MISSING)?;
    Ok(space)
}

fn authorized_origin(tools: &TurnTools, origin: Option<&Workspace>) -> Result<()> {
    if origin.is_some_and(|space| !tools.can_read_workspace(space)) {
        return Err(MISSING.into());
    }
    Ok(())
}

fn create(
    runner: &TurnRunner<'_>,
    tools: &TurnTools,
    entries: &Entries,
    spec: Spec,
) -> Result<Entry> {
    if spec.paths.iter().map(String::len).sum::<usize>() > 2048 || spec.paths.len() > 32 {
        return Err("最多指定 32 个路径".into());
    }
    let (origin, parent) = match spec.source_id.as_deref() {
        None | Some(SHARED) => (None, None),
        Some(id) if id.starts_with("project:") => (Some(project_workspace(runner, id)?), None),
        Some(id) => {
            let entry = entries.get(id).ok_or(MISSING)?;
            (entry.origin.clone(), Some(entry))
        }
    };
    authorized_origin(tools, origin.as_ref())?;
    let base = match (parent, origin.as_ref()) {
        (Some(entry), _) => &entry.root.root,
        (None, Some(space)) => &space.root,
        (None, None) => original(runner)?,
    };
    let revision = spec
        .revision
        .as_deref()
        .or_else(|| (spec.kind == Kind::Worktree).then_some("HEAD"));
    if revision.is_some() && parent.is_some() {
        return Err("Git 提交只能来自已绑定的真实工作区".into());
    }
    let owner = origin.as_ref().or(runner.workspace.as_ref()).map(|s| s.id);
    let capture = source::capture(base, revision, &spec.paths, &runner.cancel, |path| {
        tools.path_allowed_at(owner, path)
    })?;
    authorized_origin(tools, origin.as_ref())?;
    if !tools.authorize_observation() {
        return Err("读取授权已变化".into());
    }
    let root = Arc::new(Isolation::new()?);
    let count = capture.files.len();
    for (name, body) in capture.files {
        if runner.cancel.is_cancelled()
            || !source::in_scope(&spec.paths, &name)
            || workspace::normalized_file(&name)? != name
        {
            return Err("取样已取消或路径超出范围".into());
        }
        let path = Path::new(&root.root).join(name);
        fs::create_dir_all(path.parent().ok_or("非法工作区路径")?)?;
        fs::File::create_new(path)?.write_all(body.as_bytes())?;
    }
    Ok(Entry {
        spec,
        origin,
        root,
        commit: capture.commit,
        skipped: capture.skipped,
        count,
        changes: Changes::new(),
        inputs: vec![],
        published: Default::default(),
    })
}

fn allowed(runner: &TurnRunner<'_>, tools: &TurnTools) -> std::result::Result<(), String> {
    runner.check_pause().map_err(|_| "运行已暂停")?;
    if runner.cancel.is_cancelled()
        || !runner.steering.accept_reply(false)
        || !tools.authorize_observation()
    {
        return Err("本轮运行或读取权限已经变化".into());
    }
    Ok(())
}

impl Registry {
    fn metadata(
        &self,
        runner: &TurnRunner<'_>,
        tools: &TurnTools,
        space: &Workspace,
        revision: i64,
        refresh: bool,
    ) -> Value {
        if !tools.can_describe_git(space) {
            return json!({"git":null});
        }
        if !refresh
            && let Some(last) = self.summaries.lock().unwrap().get(&space.id)
            && last.revision == revision
            && last.root == space.root
            && last.checked.elapsed() < Duration::from_secs(1)
        {
            let mut view = last.value.clone();
            view["age_ms"] = json!(last.checked.elapsed().as_millis());
            return view;
        }
        let status = json!({"operation":"status"});
        let view = crate::tools::git::summary(&space.root, &runner.cancel, |p| {
            tools.git_path_allowed(space, p, &status, None)
        });
        self.summaries.lock().unwrap().insert(
            space.id,
            GitSummary {
                root: space.root.clone(),
                revision,
                checked: Instant::now(),
                value: view.clone(),
            },
        );
        view
    }

    pub(super) fn view(&self, runner: &TurnRunner<'_>, tools: Option<&TurnTools>) -> Vec<Value> {
        tokio::task::block_in_place(|| self.describe(runner, tools, false, None))
    }

    /// 附带的目录概览可使用最近一秒的状态。显式 list 与 inspect 重新查询，后者只访问指定目录。
    fn describe(
        &self,
        runner: &TurnRunner<'_>,
        tools: Option<&TurnTools>,
        refresh: bool,
        only: Option<&str>,
    ) -> Vec<Value> {
        let empty = || vec![json!({"id":SHARED,"kind":"shared","git":false})];
        let Some(tools) = tools else {
            return empty();
        };
        let live = || {
            !runner.cancel.is_cancelled()
                && runner.project_id == tools.project_id()
                && runner
                    .store
                    .info(runner.conversation_id)
                    .is_ok_and(|info| info.project_id == runner.project_id)
        };
        let Some(grants) = tools.readable_workspaces().filter(|_| live()) else {
            return empty();
        };
        let (revision, spaces) = &grants;
        let mut values = empty();
        for space in spaces {
            let shared = runner.workspace.as_ref() == Some(space);
            let id = if shared {
                SHARED.to_owned()
            } else {
                format!("project:{}", space.id)
            };
            if only.is_some_and(|wanted| wanted != id)
                || (!shared && runner.project_id.is_none())
                || !tools.path_allowed_at(Some(space.id), ".")
                || runner.cancel.is_cancelled()
                || workspace::document_directory(&space.root, "").is_err()
            {
                continue;
            }
            let mut item = self.metadata(runner, tools, space, *revision, refresh);
            item["project_workspace_id"] = json!(space.id);
            item["path"] = json!(space.root);
            item["id"] = json!(id);
            if shared {
                item["kind"] = json!(SHARED);
                values[0] = item;
            } else {
                item["kind"] = json!("project");
                values.push(item);
            }
        }
        if only.is_none() {
            values.extend(
                self.entries
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, e)| {
                        e.origin
                            .as_ref()
                            .is_none_or(|origin| spaces.contains(origin))
                    })
                    .map(|(id, e)| e.view(id)),
            );
        }
        if !live() || tools.readable_workspaces().as_ref() != Some(&grants) {
            return empty();
        }
        values
    }

    pub(super) fn lease(
        &self,
        runner: &TurnRunner<'_>,
        id: &str,
        mode: PermissionMode,
    ) -> Result<Lease> {
        if id == SHARED {
            return Ok(Lease {
                id: id.into(),
                mounted: None,
                kind: None,
                origin: None,
                paths: vec![],
            });
        }
        if id.starts_with("project:") {
            if mode != PermissionMode::ReadOnly {
                return Err("已绑定的其他目录仅限只读，请从该目录创建独立副本".into());
            }
            let space = project_workspace(runner, id)?;
            return Ok(Lease {
                id: id.into(),
                mounted: None,
                kind: None,
                origin: Some(space),
                paths: vec![],
            });
        }
        let entries = self.entries.lock().unwrap();
        let e = entries.get(id).ok_or(MISSING)?;
        if mode != PermissionMode::ReadOnly
            && (e.spec.kind == Kind::Snapshot || mode != PermissionMode::Workspace)
        {
            return Err("独立工作区只支持 read_only 或授权的 workspace，快照仅可读".into());
        }
        if let Some(space) = &e.origin
            && project_workspace(runner, &format!("project:{}", space.id))? != *space
        {
            return Err(MISSING.into());
        }
        Ok(Lease {
            id: id.into(),
            mounted: Some(e.root.clone()),
            kind: Some(e.spec.kind),
            origin: e.origin.clone(),
            paths: e.spec.paths.clone(),
        })
    }

    /// 暂存不更改项目、不产生主线验收凭证。对同一副本的竞争写入仍校验原版本。
    pub(super) fn stage(
        &self,
        runner: &TurnRunner<'_>,
        tools: &TurnTools,
        lease: &Lease,
        space: Arc<Isolation>,
        ancestors: &[Arc<Isolation>],
    ) -> Result<bool> {
        if !lease.authorized(tools) {
            return Err(MISSING.into());
        }
        let changes = space.modifications();
        if changes.is_empty() {
            return Ok(false);
        }
        let mut entries = self.entries.lock().unwrap();
        let e = entries
            .get_mut(&lease.id)
            .ok_or("请先选择可写的隔离工作区")?;
        e.accepts(&changes)?;
        let root = &e.root.root;
        let check = || {
            allowed(runner, tools)?;
            authorized_origin(tools, e.origin.as_ref()).map_err(|_| MISSING.to_owned())?;
            tools.authorize_merge(PermissionMode::Workspace)?;
            if !space.current(root, false, &runner.cancel, || {
                tools.authorize_observation()
            }) {
                return Err("暂存前读取依赖已经变化".to_owned());
            }
            Ok(())
        };
        workspace::apply_changes(root, &changes, &runner.cancel, check, || {
            tools.authorize_merge(PermissionMode::Workspace)
        })?;
        for ancestor in ancestors {
            if let Some(input) = e
                .inputs
                .iter_mut()
                .find(|input| Arc::ptr_eq(ancestor, &input.space))
            {
                input.upstream = true;
            } else {
                e.inputs.push(Input {
                    space: ancestor.clone(),
                    upstream: true,
                });
            }
        }
        e.inputs.push(Input {
            space,
            upstream: false,
        });
        e.record(&changes);
        Ok(true)
    }
}

fn merge(
    runner: &TurnRunner<'_>,
    agent: i64,
    tools: &TurnTools,
    entries: &mut Entries,
    id: &str,
    target: &str,
    paths: Option<Vec<String>>,
) -> Result<Value> {
    let e = entries.get(id).ok_or(MISSING)?;
    authorized_origin(tools, e.origin.as_ref())?;
    if e.origin.as_ref() != entries.get(target).and_then(|entry| entry.origin.as_ref()) {
        return Err("不同授权来源之间不能直接发布变更".into());
    }
    if id == target {
        return Err("合并目标不能是源工作区".into());
    }
    e.idle(true)?;
    let changes: Vec<_> = e
        .changes
        .values()
        .filter(|d| paths.as_ref().is_none_or(|p| p.contains(&d.path)))
        .cloned()
        .collect();
    if changes.is_empty() || paths.as_ref().is_some_and(|p| p.len() != changes.len()) {
        return Err("没有可合并的变化，或选择包含重复、未暂存路径".into());
    }
    let root = if target == SHARED {
        original(runner)?
    } else {
        let dest = entries.get(target).ok_or(MISSING)?;
        dest.accepts(&changes)?;
        &dest.root.root
    };
    let inputs = e.inputs.clone();
    let mut selected: Changes = changes
        .iter()
        .map(|d| (d.path.clone(), d.clone()))
        .collect();
    let prior = e.published.get(target);
    if let Some(prior) = prior {
        for (path, delta) in prior {
            if !selected.contains_key(path) {
                selected.insert(path.clone(), delta.clone());
            }
        }
    }
    let authorize = || {
        allowed(runner, tools)?;
        tools.authorize_merge(PermissionMode::Workspace)?;
        let state = runner
            .store
            .supervisor_state(runner.run_id)
            .map_err(|_| "无法复核调度权限")?
            .ok_or("调度权限已失效")?;
        let limit: Option<PermissionMode> =
            serde_json::from_value(state["state"]["limit"].clone()).map_err(|_| "无法核对权限")?;
        if limit.is_some_and(|l| l < PermissionMode::Workspace) {
            return Err("工作区写权限已收紧".to_owned());
        }
        Ok(())
    };
    let check = || {
        authorize()?;
        if prior.is_some_and(|prior| {
            prior
                .values()
                .any(|d| workspace::read(root, &d.path).ok() != d.after)
        }) {
            return Err("先前合并的目标文件已被外部修改".into());
        }
        if inputs.iter().any(|input| {
            !input
                .space
                .dependencies_match(root, &selected, input.upstream, &runner.cancel)
        }) {
            return Err("目标的已读依赖已变化".to_owned());
        }
        Ok(())
    };
    check()?;
    let shared = target == SHARED;
    let step = if shared {
        Some(runner.store.begin_step(
            runner.run_id,
            agent,
            StepKind::Control,
            "supervisor_merge",
            None,
            Some(&json!({"workspace_id":id,"files":changes.len()}).to_string()),
        )?)
    } else {
        None
    };
    let result = workspace::apply_changes(root, &changes, &runner.cancel, check, || {
        authorize()?;
        if shared {
            runner
                .store
                .record_batch(runner.run_id, &changes)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    let unknown = result.as_ref().is_err_and(|s| s.contains("需人工复核"));
    if (result.is_ok() || unknown) && shared {
        runner.steering.note_merge();
    }
    if let Some(step) = step {
        let (status, text) = if result.is_ok() {
            ("completed", "已合并，等待复验")
        } else {
            ("failed", "合并未完成，请核对版本与权限")
        };
        runner.store.update_step(step, status, Some(text))?;
    }
    if unknown {
        return Ok(
            json!({"status":"unknown","reason":"回滚未完全成功，须人工核对目标文件，不能自动重试。","target_id":target}),
        );
    }
    result.map_err(|_| "合并冲突或授权已改变，暂存保留")?;
    if !shared {
        let dest = entries.get_mut(target).ok_or(MISSING)?;
        dest.inputs.extend(inputs);
        dest.record(&changes);
    }
    let e = entries.get_mut(id).ok_or(MISSING)?;
    for d in &changes {
        e.changes.remove(&d.path);
        e.published
            .entry(target.into())
            .or_default()
            .insert(d.path.clone(), d.clone());
    }
    if e.changes.is_empty() {
        e.inputs.clear();
        e.published.clear();
    }
    Ok(json!({"target_id":target,"merged":true,"files":changes.len(),"published":shared}))
}
