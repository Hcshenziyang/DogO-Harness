//! 核对真实的模型声明、权限变化和调用结果。全程使用临时项目与内存数据库。
use super::*;
use crate::agent::DEFAULT_AGENT_ID as AGENT;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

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
    ) -> ToolResult {
        self.tools
            .call_batch(
                self.run,
                &[ToolRequest {
                    call_id: id,
                    name,
                    arguments: &args.to_string(),
                }],
                snapshot,
            )
            .await
            .unwrap()
            .pop()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn declarations_and_dispatch_share_one_policy() {
    let f = Fixture::new();
    let mut names = HashSet::new();
    for tool in builtin::TOOLS {
        assert!(names.insert(tool.name), "重复注册 {}", tool.name);
        assert_ne!(tool.name, DELEGATE_TASK);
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
            assert!(advertised.contains("read_memory"));
            let raw = list.to_string();
            assert!(raw.contains("agent/笔记.md") && !raw.contains("不应放进工具定义的正文"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn both_snapshot_and_current_grants_are_required_before_writing() {
    let f = Fixture::new();
    let input = json!({"path":"result.txt","content":"new"});
    f.policy(true, false);
    let prior = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    f.policy(true, true);
    let allowed = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(
        f.invoke(&prior, "a", "write_file", input.clone())
            .await
            .failed()
    );
    let summary = f.tools.snapshot(ToolScope::Summary).await.unwrap();
    assert!(
        f.invoke(&summary, "b", "write_file", input.clone())
            .await
            .failed()
    );
    f.policy(true, false);
    assert!(f.invoke(&allowed, "c", "write_file", input).await.failed());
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
    assert_eq!(result.effect, Effect::ReadFile);
    assert_eq!(body, result.text);
    assert!(!result.failed());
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
        !result.failed() && result.text.contains("only-in-helper"),
        "{}",
        result.text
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
    assert!(revoked.failed() && !revoked.text.contains("only-in-helper"));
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

mod policy;
