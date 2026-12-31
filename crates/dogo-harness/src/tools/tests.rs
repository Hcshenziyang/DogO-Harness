//! 核对真实的模型声明、权限变化和调用结果。全程使用临时项目与内存数据库。
use super::*;
use crate::agent::DEFAULT_AGENT_ID as AGENT;
use dogo_agent::{ToolCall, ToolOutput, ToolStatus};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

fn request(id: &str, name: &str, args: Value) -> ToolCall {
    ToolCall {
        call_id: id.to_string(),
        name: name.to_string(),
        arguments: args.to_string(),
        status: None,
    }
}

struct Fixture {
    root: PathBuf,
    tools: TurnTools,
    run: i64,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(root.join("data/agents/1")).unwrap();
        fs::write(root.join("data/agents/1/笔记.md"), "不应放进工具定义的正文").unwrap();
        let path = root.to_str().unwrap();
        let store = SqliteStore::open(Path::new(":memory:"), "test")
            .unwrap()
            .mount_documents(&root.join("data"))
            .unwrap();
        let project = store.create_project("测试项目", None).unwrap();
        let workspace = store.attach_workspace(project.id, path).unwrap();
        let conversation = store.create(AGENT, Some(project.id)).unwrap();
        let run = store
            .create_run(conversation.id, AGENT, Some(workspace), "test", &json!({}))
            .unwrap();
        let mut tools = ToolResources::new(
            store.clone(),
            crate::config::HostAccess::Standard,
            Default::default(),
            super::ToolCapabilities {
                computer_driver: false,
                image_tool: None,
                background: true,
            },
        )
        .turn(
            &store.agent(AGENT).unwrap(),
            Some(crate::workspace::Workspace {
                id: workspace,
                root: path.to_owned(),
            }),
            Some(Default::default()),
            Default::default(),
        )
        .unwrap();
        tools.project = Some(project.id);
        Self { root, tools, run }
    }
    fn policy(&self, read: bool, write: bool) {
        let store = &self.tools.store;
        let mut policy = store.tool_policy(AGENT).unwrap();
        policy.read_file = read;
        policy.write_file = write;
        policy.run_command = true;
        policy.memory_update = true;
        assert!(store.save_tool_policy(AGENT, &policy).unwrap());
    }
    async fn invoke(
        &self,
        snapshot: &ToolSnapshot,
        id: &str,
        name: &str,
        args: Value,
    ) -> ToolOutput {
        self.tools
            .call_batch(self.run, &[request(id, name, args)], snapshot, &())
            .await
            .unwrap()
            .pop()
            .unwrap()
            .output
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn disabled_memory_excludes_files_and_rejects_guessed_tool_names() {
    let f = Fixture::new();
    f.policy(true, true);
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let list = Value::Array(snapshot.definitions()).to_string();
    assert!(!list.contains("笔记.md"));
    assert!(list.contains("read_file"));
    for (name, args) in [
        ("read_memory", json!({"name":"agent/笔记.md"})),
        (
            "write_memory",
            json!({"name":"secret.md","body":"not allowed"}),
        ),
        ("memory_update", json!({"memory":"not allowed"})),
    ] {
        assert!(!list.contains(name));
        let result = f.invoke(&snapshot, name, name, args).await;
        assert_eq!(result.status, dogo_agent::ToolStatus::NotExecuted);
    }
    assert!(!f.root.join("data/agents/1/secret.md").exists());
    assert!(
        f.tools
            .store
            .agent(AGENT)
            .unwrap()
            .settings
            .memory
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn declarations_and_dispatch_share_one_policy() {
    let f = Fixture::new();
    let mut names = HashSet::new();
    for tool in builtin::TOOLS {
        assert!(names.insert(tool.name), "重复注册 {}", tool.name);
        assert!(!is_control_call(tool.name));
        assert!(!tool.description.is_empty());
    }
    for (read, write) in [(true, true), (true, false), (false, true), (false, false)] {
        f.policy(read, write);
        for scope in [ToolScope::Standard, ToolScope::Review, ToolScope::Summary] {
            let snapshot = f.tools.snapshot(scope).await.unwrap();
            let list = Value::Array(snapshot.definitions());
            let advertised: HashSet<_> = list
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect();
            for tool in builtin::TOOLS {
                assert_eq!(
                    advertised.contains(tool.name),
                    tool.access
                        .authorize(tool.name, &snapshot, &f.tools)
                        .is_ok(),
                    "{}",
                    tool.name
                );
            }
            if scope == ToolScope::Summary {
                assert!(advertised.is_empty());
                continue;
            }
            assert_eq!(
                advertised.contains("write_file"),
                write && scope == ToolScope::Standard
            );
            assert_eq!(
                advertised.contains("edit_file"),
                read && write && scope == ToolScope::Standard
            );
            assert_eq!(advertised.contains("read_file"), read);
            assert_eq!(
                advertised.contains("run_command"),
                scope == ToolScope::Standard
            );
            assert!(!advertised.contains("read_memory"));
            let raw = list.to_string();
            assert!(!raw.contains("agent/笔记.md"));
            assert!(!raw.contains("不应放进工具定义的正文"));
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn git_requires_the_same_bound_repository_and_live_read_policy() {
    let mut f = Fixture::new();
    f.policy(true, false);
    let init = |path: &Path| {
        assert!(
            std::process::Command::new("git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(path)
                .args(["init", "-q", "--template="])
                .status()
                .unwrap()
                .success()
        );
    };
    let status = json!({"operation":"status"});
    let before = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(!before.exposes("git_query"));
    init(&f.root);
    let ready = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(ready.exposes("git_query"));
    assert_eq!(
        f.invoke(&ready, "visible", "git_query", status.clone())
            .await
            .status,
        ToolStatus::Completed
    );
    f.policy(false, false);
    assert_eq!(
        f.invoke(&ready, "revoked", "git_query", status.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );
    f.policy(true, false);
    assert_eq!(
        f.invoke(&ready, "stale", "git_query", status.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );
    let current = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let project = f.tools.project.unwrap();
    let other = f.root.join("second");
    fs::create_dir(&other).unwrap();
    init(&other);
    let other = other.to_str().unwrap();
    let id = f.tools.store.attach_workspace(project, other).unwrap();
    f.tools.workspace = Some(crate::workspace::Workspace {
        id,
        root: other.to_owned(),
    });
    assert_eq!(
        f.invoke(&current, "changed", "git_query", status.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );
    let selected = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(f.tools.store.detach_workspace(project, id).unwrap());
    assert_eq!(
        f.invoke(&selected, "detached", "git_query", status)
            .await
            .status,
        ToolStatus::NotExecuted
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn both_snapshot_and_current_grants_are_required_before_writing() {
    let f = Fixture::new();
    let input = json!({"path":"result.txt","content":"new"});
    f.policy(true, false);
    let prior = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.policy(true, true);
    let allowed = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert_eq!(
        f.invoke(&prior, "a", "write_file", input.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );
    let summary = f.tools.snapshot(ToolScope::Summary).await.unwrap();
    assert_eq!(
        f.invoke(&summary, "b", "write_file", input.clone())
            .await
            .status,
        ToolStatus::NotExecuted
    );
    f.policy(true, false);
    assert_eq!(
        f.invoke(&allowed, "c", "write_file", input).await.status,
        ToolStatus::NotExecuted
    );
    assert!(!f.root.join("result.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn json_in_file_content_cannot_report_a_tool_failure() {
    let f = Fixture::new();
    f.policy(true, false);
    let body = json!({"error":"user data","success":false,"check_passed":false}).to_string();
    fs::write(f.root.join("data.json"), &body).unwrap();
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let result = f
        .invoke(&snapshot, "a", "read_file", json!({"path":"data.json"}))
        .await;
    assert_eq!(
        snapshot.router.get("read_file").unwrap().effect(),
        Effect::ReadFile
    );
    assert_eq!(body, result.output);
    assert_eq!(result.status, ToolStatus::Completed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn revoking_a_skill_dependency_also_revokes_the_compound_body() {
    let f = Fixture::new();
    f.policy(true, false);
    for (name, body) in [
        ("helper", "# helper\nonly-in-helper"),
        ("task", "---\nrequires: helper\n---\n# task\ncall helper"),
    ] {
        let root = f.root.join(".agents/skills").join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("SKILL.md"), body).unwrap();
    }
    let prior = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let args = json!({"name":"task"});
    let result = f.invoke(&prior, "a", "load_skill", args.clone()).await;
    assert!(
        result.status == ToolStatus::Completed && result.output.contains("only-in-helper"),
        "{}",
        result.output
    );
    let mut agent = f.tools.store.agent(AGENT).unwrap();
    agent.settings.preferences.skill_mode = crate::agent::SkillMode::Selected;
    agent.settings.preferences.skills.insert("task".into());
    assert!(
        f.tools
            .store
            .update_agent(AGENT, agent.revision, &agent.settings)
            .unwrap()
            .is_some()
    );
    let revoked = f.invoke(&prior, "b", "load_skill", args).await;
    assert!(
        revoked.status == ToolStatus::NotExecuted && !revoked.output.contains("only-in-helper")
    );
    let current = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(current.loadable_skills().next().is_none());
}

use std::{sync::mpsc, time::Duration};
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn waiting_for_the_tool_snapshot_leaves_a_worker_available() {
    let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
    let turn = ToolResources::new(
        store.clone(),
        crate::config::HostAccess::Standard,
        Default::default(),
        super::ToolCapabilities {
            computer_driver: false,
            image_tool: None,
            background: true,
        },
    )
    .turn(&store.agent(AGENT).unwrap(), None, None, Default::default())
    .unwrap();
    let timeout = Duration::from_secs(3);
    let (snapshot, responsive) = {
        let _db = store.test_connection();
        let (started, waiting) = mpsc::channel();
        let snapshot = tokio::spawn(async move {
            started.send(()).unwrap();
            turn.snapshot(ToolScope::Standard).await.unwrap();
        });
        waiting.recv_timeout(timeout).unwrap();
        // 快照在等 SQLite 时，无关任务应能在锁释放前得到调度。
        let (pulse, received) = mpsc::channel();
        tokio::spawn(async move {
            let _ = pulse.send(());
        });
        (snapshot, received.recv_timeout(timeout).is_ok())
    };
    snapshot.await.unwrap();
    assert!(
        responsive,
        "工具快照等待 SQLite 时占住了唯一的 Tokio 工作线程"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn failed_journal_rolls_back_and_stops_subsequent_writes() {
    let mut f = Fixture::new();
    f.policy(true, true);
    f.tools.track(f.run);
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools.store.test_connection().execute_batch(
        "CREATE TRIGGER reject_audit BEFORE INSERT ON file_changes WHEN new.path='first' BEGIN SELECT RAISE(ABORT, 'journal failure'); END"
    ).unwrap();
    let requests = ["first", "second"]
        .map(|path| request(path, "write_file", json!({"path":path,"content":"test"})));
    let result = f.tools.call_batch(f.run, &requests, &snapshot, &()).await;
    let Err(error) = result else {
        panic!("变更记录写入失败时仍继续运行")
    };
    assert!(error.is::<workspace::JournalError>());
    assert!(error.source().unwrap().is::<rusqlite::Error>());
    assert!(!f.root.join("first").exists());
    assert!(!f.root.join("second").exists());
}

mod policy;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn driver_follows_the_acting_agent_and_rechecks_revocation() {
    let mut fixture = Fixture::new();
    fixture.tools.capabilities.computer_driver = true;
    let store = &fixture.tools.store;
    let snapshot = fixture.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(!snapshot.computer_use);

    let mut policy = store.tool_policy(AGENT).unwrap();
    policy.computer_use = true;
    assert!(store.save_tool_policy(AGENT, &policy).unwrap());
    let mut snapshot = fixture.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(snapshot.computer_use);
    snapshot.add_window_tools(true).unwrap();
    assert!(snapshot.router.get("computer_tools").is_some());
    assert!(snapshot.router.get("computer_call").is_some());
    assert!(snapshot.router.get("computer_click").is_none());

    let mut policy = store.tool_policy(AGENT).unwrap();
    policy.computer_use = false;
    assert!(store.save_tool_policy(AGENT, &policy).unwrap());
    let output = fixture
        .invoke(
            &snapshot,
            "revoked",
            "computer_call",
            json!({"name":"list_windows","arguments":{}}),
        )
        .await;
    assert_eq!(output.status, ToolStatus::NotExecuted);
    assert!(
        fixture
            .tools
            .approvals
            .as_ref()
            .unwrap()
            .window
            .waiting()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn selected_groups_restrict_explicit_mentions_dependencies_and_dispatch() {
    let f = Fixture::new();
    f.policy(true, true);
    for (name, body) in [
        ("one", "# hidden-heading\nfirst-body"),
        (
            "two",
            "---\ndescription: second\nrequires: one\n---\nsecond-body",
        ),
        ("three", "---\nrequires: two\n---\nthird-body"),
        ("four", "---\nrequires: missing\n---\nfourth-body"),
    ] {
        let root = f.root.join(".agents/skills").join(name);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("SKILL.md"), body).unwrap();
    }
    let mut primary = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert_eq!(primary.skill_descriptions["one"], "");
    assert_eq!(primary.skill_descriptions["two"], "second");
    assert!(primary.skill_descriptions.contains_key("four"));
    assert!(!primary.skills.contains_key("four"));
    let names = |s: &[&str]| s.iter().map(|x| x.to_string()).collect();
    let tools = names(&["read_file", "load_skill"]);
    let subset = names(&["two", "three"]);
    primary.select_groups(Some(&tools), Some(&subset));
    assert_eq!(primary.definitions().len(), 1);
    assert!(!primary.exposes("write_file") && !primary.exposes("load_skill"));
    assert_eq!(primary.skill_instructions("base", "$three"), "base");
    let write = f
        .invoke(
            &primary,
            "a",
            "write_file",
            json!({"path":"must-not-exist","content":"x"}),
        )
        .await;
    assert_eq!(write.status, ToolStatus::NotExecuted);
    assert!(!f.root.join("must-not-exist").exists());

    let mut worker = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    worker.select_groups(Some(&tools), Some(&names(&["one", "two"])));
    let instruction = worker.skill_instructions("base", "$two $three");
    assert!(instruction.contains("first-body") && instruction.contains("second-body"));
    assert!(!instruction.contains("third-body"));
    let denied = f
        .invoke(&worker, "b", "load_skill", json!({"name":"three"}))
        .await;
    assert_eq!(denied.status, ToolStatus::NotExecuted);
    let permitted = f
        .invoke(&worker, "c", "load_skill", json!({"name":"two"}))
        .await;
    assert_eq!(permitted.status, ToolStatus::Completed);
    assert!(permitted.output.contains("first-body"));
    assert!(!primary.exposes("load_skill"));
    worker.select_groups(Some(&Default::default()), None);
    assert!(worker.definitions().is_empty());
    assert_eq!(worker.skill_instructions("base", "$one $two"), "base");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn empty_computer_group_removes_screenshot_authority() {
    let f = Fixture::new();
    let mut policy = f.tools.store.tool_policy(AGENT).unwrap();
    policy.computer_use = true;
    assert!(f.tools.store.save_tool_policy(AGENT, &policy).unwrap());
    let mut snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    snapshot.add_window_tools(true).unwrap();
    assert!(snapshot.computer_use && snapshot.exposes("computer_call"));
    snapshot.select_groups(Some(&Default::default()), None);
    assert!(!snapshot.computer_use && !snapshot.exposes("computer_call"));
}

#[test]
fn online_descriptions_exclude_private_metadata() {
    assert_eq!(
        catalog_purpose("  校验表单，对比 API 响应  "),
        "校验表单，对比 API 响应"
    );
    assert_eq!(catalog_purpose(&"甲".repeat(150)).chars().count(), 120);
    for input in [
        "test\nbody",
        "check /project/config",
        "contact test@example.invalid",
        "Authorization: Bearer abc",
        "API_KEY: foo",
        "acbd1234567890abc12345678901234567890",
    ] {
        assert_eq!(catalog_purpose(input), "");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn group_catalog_reuses_only_metadata_and_refreshes_authority() {
    let f = Fixture::new();
    f.policy(true, true);
    let dir = f.root.join(".agents/skills/qa");
    fs::create_dir_all(&dir).unwrap();
    let skill = dir.join("SKILL.md");
    fs::write(&skill, "---\ndescription: first\n---\n# private").unwrap();
    let offered = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.tools.remember_catalog(&offered);
    fs::write(&skill, "---\ndescription: second\n---\n# newer").unwrap();
    // 紧接着的调度复用执行预检得到的描述，不重新访问文件。
    assert_eq!(f.tools.catalog(None).await.unwrap().skills["qa"], "first");
    let fresh = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert_eq!(fresh.skill_descriptions["qa"], "second");
    assert!(fresh.skill_instructions("base", "$qa").contains("# newer"));
    f.tools.remember_catalog(&fresh);
    f.policy(false, false);
    let revoked = f.tools.catalog(None).await.unwrap();
    assert!(revoked.skills.is_empty() && !revoked.tools.contains_key("load_skill"));
    assert!(!revoked.tools.contains_key("write_file"));
}
