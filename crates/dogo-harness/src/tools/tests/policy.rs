//! 在真实快照和 SQLite 记录上核对策略、审批及其副作用。
use super::*;
use crate::config::ToolCallPolicy;

impl Fixture {
    fn with_rules(rules: Value) -> Self {
        let mut f = Self::new();
        f.policy(true, true);
        f.tools.policy = Arc::new(
            ToolCallPolicy::parse(&json!({"default":"allow","rules":rules}).to_string()).unwrap(),
        );
        f
    }

    fn gate(&self) -> &ApprovalGate {
        self.tools.approvals.as_deref().unwrap()
    }

    async fn pending(&self) -> Value {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(card) = self.gate().progress()
                    && card["pending"] == true
                {
                    return card;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("未出现预期审批")
    }

    fn step(&self, id: &str) -> (String, Option<String>, Option<String>) {
        self.tools
            .store
            .test_connection()
            .query_row(
                "SELECT status,detail,result FROM run_steps WHERE run_id=?1 AND call_id=?2",
                (self.run, id),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn final_model_catalog_only_restricts_real_bindings() {
    let f = Fixture::with_rules(json!([]));
    let mut snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    assert!(snapshot.router.get("write_file").is_some());
    snapshot.restrict_to(&[
        json!({"name":"read_file"}),
        json!({"name":"forged"}),
        json!({"name":"plan_tasks"}),
    ]);
    assert_eq!(snapshot.definitions().len(), 1);
    assert_eq!(snapshot.definitions()[0]["name"], "read_file");
    for name in ["write_file", "forged", "plan_tasks", "mcp__ghost__read"] {
        let result = f
            .invoke(&snapshot, name, name, json!({"path":"x","content":"no"}))
            .await;
        assert!(result.failed() && result.text.contains("没有可用的已授权工具"));
    }
    assert!(!f.root.join("x").exists());
    assert!(f.gate().progress().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn writes_are_decided_by_argument_and_rechecked_after_approval() {
    let f = Fixture::with_rules(json!([
        {"id":"blocked","tool":"write_file","when":{"/path":"blocked"},"action":"deny"},
        {"id":"confirm","source":"builtin","tool":"write_file","when":{"/path":"review"},"action":"ask"}
    ]));
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let input = |name: &str| json!({"path":name,"content":"private-text"});
    assert!(
        !f.invoke(&snapshot, "ok", "write_file", input("allowed"))
            .await
            .failed()
    );
    assert_eq!(
        fs::read_to_string(f.root.join("allowed")).unwrap(),
        "private-text"
    );
    let blocked = f
        .invoke(&snapshot, "denied", "write_file", input("blocked"))
        .await;
    assert!(blocked.failed() && blocked.text.contains("blocked"));
    assert!(!f.root.join("blocked").exists());
    assert!(f.gate().progress().is_none());
    for (call_id, allow, revoke) in [
        ("no", false, false),
        ("revoked", true, true),
        ("yes", true, false),
    ] {
        f.policy(true, true);
        let decide = async {
            let card = f.pending().await;
            let id = card["id"].as_u64().unwrap();
            assert_eq!(card["kind"], "tool");
            assert_eq!(card["rule"], "confirm");
            assert_eq!(card["source"], "builtin");
            assert_eq!(card["tool"], "write_file");
            assert_eq!(
                serde_json::from_str::<Value>(card["arguments"].as_str().unwrap()).unwrap(),
                input("review")
            );
            let (status, detail, _) = f.step(call_id);
            assert_eq!(status, "awaiting_approval");
            assert!(!detail.unwrap().contains("private-text"));
            assert!(!f.gate().decide(id, true, "workspace"));
            assert!(!f.root.join("review").exists());
            if revoke {
                f.policy(true, false);
            }
            assert!(f.gate().decide(id, allow, "once"));
            assert!(!f.gate().decide(id, true, "once"));
        };
        let (result, ()) = tokio::join!(
            f.invoke(&snapshot, call_id, "write_file", input("review")),
            decide
        );
        let executed = allow && !revoke;
        assert_eq!(!result.failed(), executed);
        assert_eq!(f.root.join("review").exists(), executed);
        assert!(f.gate().progress().is_none());
    }
    assert_eq!(
        fs::read_to_string(f.root.join("review")).unwrap(),
        "private-text"
    );
    let (status, detail, _) = f.step("yes");
    assert_eq!(status, "completed");
    let detail: Value = serde_json::from_str(&detail.unwrap()).unwrap();
    assert_eq!(detail["approval"], "manual");
    assert_eq!(detail["scope"], "once");
    assert!(detail.get("isolated").is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn missing_channel_cancellation_and_invalid_arguments_fail_closed() {
    let mut f = Fixture::with_rules(json!([{"id":"confirm","action":"ask"}]));
    f.tools.approvals = None;
    let args = json!({"path":"never","content":"text"});
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let missing = f
        .invoke(&snapshot, "missing", "write_file", args.clone())
        .await;
    assert!(missing.failed() && missing.text.contains("审批通道"));
    f.tools.approvals = Some(Default::default());
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    let invalid = f.invoke(&snapshot, "bad", "write_file", json!([])).await;
    assert!(invalid.failed() && invalid.text.contains("JSON"));
    let cancel = async {
        let card = f.pending().await;
        f.tools.cancel.cancel();
        card["id"].as_u64().unwrap()
    };
    let (cancelled, id) = tokio::join!(f.invoke(&snapshot, "cancel", "write_file", args), cancel);
    assert!(cancelled.failed());
    assert!(!f.gate().decide(id, true, "once"));
    assert!(f.gate().progress().is_none());
    assert!(!f.root.join("never").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn force_one_command_confirmation_even_for_directory_queries() {
    let f = Fixture::with_rules(json!([
        {"id":"pwd","tool":"run_command","when":{"/command":"pwd"},"action":"ask"},
        {"id":"others","tool":"run_command","action":"allow"}
    ]));
    let store = &f.tools.store;
    let mut policy = store.tool_policy(AGENT).unwrap();
    policy.auto_directory_queries = true;
    assert!(store.save_tool_policy(AGENT, &policy).unwrap());
    let snapshot = f.tools.snapshot(ToolScope::Standard).await.unwrap();
    for (text, forced) in [("pwd", true), ("printf ordinary", false)] {
        let decide = async {
            let card = f.pending().await;
            let id = card["id"].as_u64().unwrap();
            assert_eq!(card["kind"], "command");
            assert_eq!(card["command"], text);
            assert_eq!(card["once"], forced);
            if forced {
                assert!(!f.gate().decide(id, true, "task"));
            }
            assert!(f.gate().decide(id, true, "once"));
        };
        let (outcome, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                f.invoke(&snapshot, text, "run_command", json!({"command":text})),
                decide
            )
        })
        .await
        .expect("同一命令要求了两次审批");
        assert!(!outcome.failed(), "{}", outcome.text);
        let detail: Value = serde_json::from_str(&f.step(text).1.unwrap()).unwrap();
        assert_eq!(detail["approval"], "manual");
        assert_eq!(detail["scope"], "once");
        assert_eq!(
            detail["policy"]["action"],
            if forced { "ask" } else { "allow" }
        );
    }
}
