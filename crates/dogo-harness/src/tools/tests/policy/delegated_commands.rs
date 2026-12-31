//! 独立分工复用真实工具路由、讨论状态、审批通道和文件日志。只操作内存数据库与临时目录。
use super::*;
use crate::events::step_log::{StepLog, WORKER_STEP};

fn discussion(f: &mut Fixture) -> i64 {
    f.tools
        .set_permission_mode(Some(LivePermissionMode::new(PermissionMode::Full)));
    f.tools.set_limit(Some(PermissionMode::Workspace));
    let db = &f.tools.store;
    db.task_context(f.run, "fixture").unwrap().unwrap();
    db.set_run_status(f.run, "running", None, &[]).unwrap();
    db.supervisor_record(
        f.run,
        &json!({"policy":{"enabled":true},"state":{}}),
        &Value::Null,
    )
    .unwrap();
    let question = db.enqueue_discussion(f.run, None, "验证").unwrap();
    let id = db
        .start_discussion_agent(
            f.run,
            question,
            &json!({"message":"验证","workspace_id":"w1"}),
        )
        .unwrap();
    assert!(id > 0);
    id
}

async fn snapshot(f: &Fixture, view: &Isolation) -> ToolSnapshot {
    let mut result = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    result.isolate(&view.root);
    result
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_requires_explicit_assignment_and_current_workspace_authority() {
    let mut f = Fixture::with_rules(json!([]));
    let id = discussion(&mut f);
    let shared = Isolation::new().unwrap();
    shared.bind(&mut f.tools);
    f.tools.enable_isolated_commands(id, "shared");
    assert!(!snapshot(&f, &shared).await.exposes(RUN_COMMAND));

    let base = Isolation::new().unwrap();
    let view = Isolation::from_source_paths(&base.root, vec![]).unwrap();
    view.bind(&mut f.tools);
    assert!(!snapshot(&f, &view).await.exposes(RUN_COMMAND));
    f.tools.enable_isolated_commands(id, "w1");
    let mut granted = snapshot(&f, &view).await;
    assert!(granted.exposes(RUN_COMMAND));
    assert!(!granted.may_change(&request("check", RUN_COMMAND, json!({"command":"pwd"}))));
    assert!(!granted.exposes("start_service"));
    assert!(
        !granted
            .definitions()
            .iter()
            .any(|d| d["name"] == RUN_COMMAND
                && d["parameters"]["properties"].get("host_access").is_some())
    );
    let outcome = f
        .invoke(
            &granted,
            "host",
            RUN_COMMAND,
            json!({"command":"pwd","host_access":true}),
        )
        .await;
    assert_eq!(outcome.status, ToolStatus::NotExecuted);
    granted.select_groups(Some(&[RUN_COMMAND.to_owned()].into()), None);
    assert!(!granted.exposes(RUN_COMMAND));
    let stale = snapshot(&f, &view).await;
    view.bind(&mut f.tools);
    assert!(!snapshot(&f, &view).await.exposes(RUN_COMMAND));
    f.tools.enable_isolated_commands(id, "w1");
    assert_eq!(
        f.invoke(&stale, "reassigned", RUN_COMMAND, json!({"command":"pwd"}))
            .await
            .status,
        ToolStatus::NotExecuted
    );
    f.policy(false, true);
    assert!(!snapshot(&f, &view).await.exposes(RUN_COMMAND));
    f.policy(true, true);
    let stale = snapshot(&f, &view).await;
    let mut rules = f.tools.store.execution_rules(AGENT).unwrap();
    rules.execution = "docker:fixture".into();
    assert!(f.tools.store.set_execution_rules(AGENT, rules).unwrap());
    assert!(!snapshot(&f, &view).await.exposes(RUN_COMMAND));
    assert_eq!(
        f.invoke(&stale, "external", RUN_COMMAND, json!({"command":"pwd"}))
            .await
            .status,
        ToolStatus::NotExecuted
    );
    assert!(f.gate().progress().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approvals_identify_the_worker_and_recheck_authority() {
    let mut f = Fixture::with_rules(json!([{"id":"review","tool":"run_command","action":"ask"}]));
    let id = discussion(&mut f);
    let base = Isolation::new().unwrap();
    let view = Isolation::from_source_paths(&base.root, vec![]).unwrap();
    view.bind(&mut f.tools);
    f.tools.enable_isolated_commands(id, "w1");
    let step = f
        .tools
        .store
        .begin_step(
            f.run,
            AGENT,
            crate::store::StepKind::Control,
            "discussion_agent",
            None,
            None,
        )
        .unwrap();
    let mode = f.tools.permissions.main.as_ref().unwrap();
    for change in ["deny", "mode", "read", "command", "supervisor"] {
        f.policy(true, true);
        mode.set(PermissionMode::Full);
        let offer = snapshot(&f, &view).await;
        let check = async {
            let card = f.pending().await;
            assert_eq!(card["once"], true);
            assert_eq!(card["isolated"], true);
            assert_eq!(card["origin"], "assignment");
            assert_eq!(card["worker_step"], step);
            assert_eq!(card["effective_mode"], "workspace");
            assert_eq!(card["workspace_id"], "w1");
            assert_eq!(card["discussion_agent_id"], id);
            assert!(card["target"].as_str().unwrap().contains("丢弃"));
            let key = card["id"].as_u64().unwrap();
            assert!(!f.gate().decide(key, true, "session"));
            match change {
                "mode" => mode.set(PermissionMode::ReadOnly),
                "read" => f.policy(false, true),
                "command" => {
                    let mut policy = f.tools.store.tool_policy(AGENT).unwrap();
                    policy.run_command = false;
                    assert!(f.tools.store.save_tool_policy(AGENT, &policy).unwrap());
                }
                "supervisor" => f
                    .tools
                    .store
                    .supervisor_record(
                        f.run,
                        &json!({"policy":{"enabled":true},"state":{"limit":"read_only"}}),
                        &Value::Null,
                    )
                    .unwrap(),
                _ => {}
            }
            assert!(f.gate().decide(key, change != "deny", "once"));
        };
        let (outcome, ()) = tokio::join!(
            WORKER_STEP.scope(
                step,
                f.invoke(&offer, change, RUN_COMMAND, json!({"command":"pwd"}))
            ),
            check
        );
        assert_eq!(outcome.status, ToolStatus::NotExecuted);
        assert!(f.tools.store.grants(AGENT).unwrap().is_empty());
        if change == "mode" {
            assert!(!snapshot(&f, &view).await.exposes(RUN_COMMAND));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_rejects_disallowed_or_out_of_scope_inputs() {
    let mut f = Fixture::with_rules(json!([
        {"id":"private","tool":"read_file","when":{"/path":"src/private"},"action":"ask"}
    ]));
    let id = discussion(&mut f);
    let base = Isolation::new().unwrap();
    let src = Path::new(&base.root).join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("private"), "protected").unwrap();
    let view = Isolation::from_source_paths(&base.root, vec!["src".into()]).unwrap();
    view.bind(&mut f.tools);
    f.tools.enable_isolated_commands(id, "w1");
    let offer = snapshot(&f, &view).await;
    let result = f
        .invoke(
            &offer,
            "private",
            RUN_COMMAND,
            json!({"command":"cat src/private"}),
        )
        .await;
    assert_eq!(result.status, ToolStatus::NotExecuted);
    assert!(!result.output.contains("protected"));
    fs::remove_file(src.join("private")).unwrap();
    let added = f
        .invoke(
            &offer,
            "new",
            "write_file",
            json!({"path":"outside","content":"ignore"}),
        )
        .await;
    assert_eq!(added.status, ToolStatus::Completed);
    let result = f
        .invoke(
            &offer,
            "path",
            RUN_COMMAND,
            json!({"command":"cat outside"}),
        )
        .await;
    assert_eq!(result.status, ToolStatus::NotExecuted);
    assert!(f.gate().progress().is_none());
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_main_workspace_grant_does_not_authorize_or_extend_a_delegated_command() {
    let mut f = Fixture::with_rules(json!([]));
    let id = discussion(&mut f);
    f.policy(true, false);
    let db = &f.tools.store;
    let grant = crate::store::Grant {
        run: f.run,
        workspace: f.tools.workspace.as_ref().unwrap().id,
        agent: AGENT,
        command: "pwd",
        isolated: true,
    };
    db.grant_command(
        &grant,
        "workspace",
        db.tool_policy(AGENT).unwrap().revision,
        db.execution_rules(AGENT).unwrap().revision,
    )
    .unwrap();
    assert_eq!(
        db.temporary_grant(&grant).unwrap().as_deref(),
        Some("workspace")
    );
    let base = Isolation::new().unwrap();
    let view = Isolation::from_source_paths(&base.root, vec![]).unwrap();
    view.bind(&mut f.tools);
    f.tools.enable_isolated_commands(id, "w1");
    let offer = snapshot(&f, &view).await;
    for (label, allow) in [("once", true), ("again", false)] {
        let decide = async {
            let card = f.pending().await;
            let key = card["id"].as_u64().unwrap();
            assert_eq!(card["once"], true);
            assert!(!f.gate().decide(key, true, "workspace"));
            assert!(f.gate().decide(key, allow, "once"));
        };
        let (outcome, ()) = tokio::join!(
            f.invoke(&offer, label, RUN_COMMAND, json!({"command":"pwd"})),
            decide
        );
        assert_eq!(
            outcome.status,
            if allow {
                ToolStatus::Completed
            } else {
                ToolStatus::NotExecuted
            }
        );
        let audit: Value = serde_json::from_str(&f.step(label).1.unwrap()).unwrap();
        assert_eq!(audit["workspace_id"], "w1");
        assert_eq!(audit["discussion_agent_id"], id);
        assert_eq!(audit["disposable"], true);
        if allow {
            assert_eq!(audit["scope"], "once");
            assert_eq!(audit["isolated"], true);
            let output: Value = serde_json::from_str(&outcome.output).unwrap();
            let path = Path::new(output["stdout"].as_str().unwrap().trim());
            assert!(path.is_absolute() && !path.exists(), "未清理一次性工作目录");
        }
    }
    assert_eq!(f.tools.store.grants(AGENT).unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_copy_uses_the_authorized_baseline_and_the_journal_only() {
    let mut f = Fixture::with_rules(json!([]));
    let id = discussion(&mut f);
    let base = Isolation::new().unwrap();
    let src = Path::new(&base.root).join("src");
    fs::create_dir(&src).unwrap();
    fs::write(src.join("untouched"), "baseline").unwrap();
    fs::write(src.join("edited"), "old").unwrap();
    let view = Isolation::from_source_paths(&base.root, vec!["src".into()]).unwrap();
    view.bind(&mut f.tools);
    f.tools.enable_isolated_commands(id, "w1");
    let offer = snapshot(&f, &view).await;
    for (label, tool, args) in [
        ("read", "read_file", json!({"path":"src/edited"})),
        (
            "edit",
            "write_file",
            json!({"path":"src/edited","content":"new"}),
        ),
        (
            "add",
            "write_file",
            json!({"path":"src/new","content":"added"}),
        ),
    ] {
        let outcome = f.invoke(&offer, label, tool, args).await;
        assert_eq!(outcome.status, ToolStatus::Completed, "{}", outcome.output);
    }
    // 稀疏目录内的额外文件或被篡改的版本均不能替代日志内容。
    fs::write(Path::new(&view.root).join("src/extra"), "ignored").unwrap();
    fs::write(Path::new(&view.root).join("src/edited"), "tampered").unwrap();
    let copy = f.tools.command_copy().unwrap();
    let dir = Path::new(&copy.root).join("src");
    assert_eq!(
        fs::read_to_string(dir.join("untouched")).unwrap(),
        "baseline"
    );
    assert_eq!(fs::read_to_string(dir.join("edited")).unwrap(), "new");
    assert_eq!(fs::read_to_string(dir.join("new")).unwrap(), "added");
    assert!(!dir.join("extra").exists());
    drop(copy);
    assert!(!dir.exists());
    #[cfg(target_os = "macos")]
    {
        let result = f.invoke(&offer, "check", RUN_COMMAND, json!({"command":"cat src/untouched src/edited src/new && printf discarded > src/edited && touch created"})).await;
        assert_eq!(result.status, ToolStatus::Completed, "{}", result.output);
        assert_eq!(
            serde_json::from_str::<Value>(&result.output).unwrap()["stdout"],
            "baselinenewadded"
        );
        assert_eq!(fs::read_to_string(src.join("edited")).unwrap(), "old");
        assert!(!Path::new(&view.root).join("created").exists());
        assert!(!f.root.join("created").exists());
        assert_eq!(view.modifications().len(), 2);
        let second = f.tools.command_copy().unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&second.root).join("src/edited")).unwrap(),
            "new"
        );
    }
    fs::write(src.join("untouched"), "changed").unwrap();
    assert!(!view.current(&base.root, false, &RunCancellation::default(), || true));
    assert!(f.tools.command_copy().is_err());
}
