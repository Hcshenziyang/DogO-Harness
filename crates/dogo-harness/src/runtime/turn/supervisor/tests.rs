use super::*;
use std::time::Duration;

fn controller() -> Supervisor {
    Supervisor {
        policy: Policy {
            enabled: true,
            version: "test".into(),
            text: "test".into(),
            reflection: true,
        },
        state: State::default(),
        journal: Default::default(),
        since: tokio::time::Instant::now(),
    }
}

#[test]
fn wakes_only_at_safe_boundaries_and_excludes_approval_time() {
    let mut s = controller();
    s.set_execution_policy(Some(ExecutionPolicy::Supervised), false);
    assert!(s.cause(false, 0).is_none() && !s.check_finish());
    s.state.tools_used = true;
    s.state.batches = 1;
    assert_eq!(s.cause(false, 0), Some("first_tools"));
    assert!(s.check_finish());
    s.state.planned = true;
    s.since -= Duration::from_secs(2400);
    assert_eq!(s.cause(false, 0), None);
    s.since = tokio::time::Instant::now();
    s.state.wake.seconds = 30;
    s.since -= Duration::from_secs(40);
    assert_eq!(s.cause(false, 0), Some("scheduled_time"));
    s.exclude_wait(Duration::from_secs(35));
    assert_eq!(s.cause(false, 0), None);
    s.state.wake.steps = 2;
    s.state.batches += 1;
    assert_eq!(s.cause(false, 0), Some("scheduled_steps"));
    s.state.last_batch = 2;
    s.since -= Duration::from_secs(500);
    assert_eq!(s.cause(false, 0), None);
    s.state.batches += 1;
    s.state.wake = WakeAt {
        event: On::Finish,
        ..WakeAt::default()
    };
    assert_eq!(s.cause(false, 0), None);
    for count in 1..=10_usize {
        s.state.failures = 0;
        assert_eq!(
            s.cause(false, count),
            count.is_power_of_two().then_some("repeated_reads")
        );
        s.state.failures = count;
        assert_eq!(
            s.cause(false, 0),
            count.is_power_of_two().then_some("failures")
        );
    }
    s.state.pending = Some("executor_report".into());
    assert_eq!(s.cause(false, 3), Some("executor_report"));
}

#[test]
fn routine_checks_are_independent_and_survive_resume() {
    for (value, first, finish, verify) in [
        (json!("simple"), false, false, false),
        (json!("supervised"), true, true, false),
        (json!({"first_tools":true}), true, false, false),
        (json!({"finish":true}), false, true, false),
        (json!({"verify":true}), false, false, true),
    ] {
        let mut ctrl = controller();
        let policy = serde_json::from_value(value).unwrap();
        ctrl.set_execution_policy(Some(policy), false);
        ctrl.state = serde_json::from_value(json!(ctrl.state)).unwrap();
        ctrl.set_execution_policy(None, false);
        ctrl.collect_facts([("read_file", ToolStatus::Completed)]);
        assert_eq!(ctrl.cause(false, 0), first.then_some("first_tools"));
        assert_eq!(ctrl.cause(true, 0), finish.then_some("finish"));
        assert_eq!(ctrl.needs_verification(), verify);
        assert_eq!(ctrl.check_finish(), finish || verify);
        ctrl.set_execution_policy(None, true);
        assert!(!ctrl.check_finish());
        assert_eq!(ctrl.cause(false, 0), None);
    }
    for value in [
        json!("off"),
        json!({"verify":"true"}),
        json!({"extra":true}),
    ] {
        assert!(serde_json::from_value::<ExecutionPolicy>(value).is_err());
    }
}

#[test]
fn simple_execution_retains_exception_and_acceptance_checks() {
    let mut ctrl = controller();
    ctrl.collect_facts([("read_file", ToolStatus::Completed)]);
    assert_eq!(ctrl.cause(false, 0), None);
    assert_eq!(ctrl.cause(false, 1), Some("repeated_reads"));
    assert!(!ctrl.check_finish());
    ctrl.state.wake.event = On::Finish;
    assert!(ctrl.check_finish());
    ctrl.state.wake.event = On::Auto;
    ctrl.state.critical = true;
    assert_eq!(ctrl.cause(false, 0), None);
    assert!(ctrl.needs_verification() && ctrl.check_finish());
    ctrl.state.uncertain = true;
    assert_eq!(ctrl.cause(false, 0), Some("first_tools"));
    assert!(ctrl.needs_verification() && ctrl.check_finish());
    for status in [
        ToolStatus::Failed,
        ToolStatus::NotExecuted,
        ToolStatus::Unknown,
    ] {
        let mut ctrl = controller();
        ctrl.collect_facts([("read_file", status)]);
        assert_eq!(ctrl.cause(false, 0), Some("failures"));
        ctrl.collect_facts([("read_file", ToolStatus::Completed)]);
        assert!(ctrl.check_finish());
    }
}

#[test]
fn only_complete_fixed_queries_skip_command_verification() {
    use crate::tools::Effect;
    let check = |command: &str, host_access, status, truncated, policy| {
        let mut ctrl = controller();
        ctrl.set_execution_policy(Some(policy), false);
        let call = ToolCall {
            name: "run_command".into(),
            call_id: "query".into(),
            arguments: json!({"command":command,"host_access":host_access}).to_string(),
            status: None,
        };
        let mut output = ToolOutput::completed(
            &call,
            json!({
                "success":true,"exit_code":0,"truncated":truncated,"stdout":"data","stderr":""
            })
            .to_string(),
        );
        output.status = status;
        ctrl.collect_facts([("run_command", status)]);
        Evidence::collect(
            &mut ctrl.state,
            &mut vec![],
            &[call],
            &[ToolResult {
                effect: Effect::Command,
                output,
            }],
        );
        (
            ctrl.cause(false, 0).is_some(),
            ctrl.needs_verification(),
            ctrl.check_finish(),
        )
    };
    let simple = ExecutionPolicy::Simple;
    let completed = ToolStatus::Completed;
    let protected = (true, true, true);
    let verify_at_delivery = (false, true, true);
    for query in [
        "pwd",
        "ls",
        "ls -la",
        "git branch",
        "git branch -a",
        "git branch --all",
        "git branch --list",
        "git branch --show-current",
        "git branch -r",
        "git branch -vv",
        "git branch -vv --all",
        "git branch --all -vv",
        "git branch -a -vv",
        "git branch -vv -a",
        "git branch -a --no-color",
        "git branch --no-color -a",
        "git status",
        "git status -s",
        "git status -sb",
        "git status --short",
        "git status --short --branch",
        "git status --porcelain",
        "git status --porcelain=v1 -b",
        "git worktree list",
        "git worktree list --porcelain",
        "git rev-parse --abbrev-ref HEAD",
        "git symbolic-ref --short HEAD",
    ] {
        assert_eq!(
            check(query, false, completed, false, simple),
            (false, false, false),
            "{query}"
        );
        assert_eq!(
            check(query, false, completed, false, ExecutionPolicy::Supervised),
            protected
        );
        assert_eq!(
            check(query, false, completed, true, simple),
            verify_at_delivery
        );
        assert_eq!(
            check(query, true, completed, false, simple),
            verify_at_delivery
        );
        assert_eq!(
            check(query, false, ToolStatus::Failed, false, simple),
            protected
        );
        assert_eq!(
            check(query, false, ToolStatus::Unknown, false, simple),
            protected
        );
    }
    for other in [
        "git branch new",
        "git branch --list; pwd",
        "git branch\nls",
        "git branch -a >out",
        "git branch --delete old",
        "git status -sb && git switch feat/a",
        "git status -sb >saved",
        "git worktree list; pwd",
        "git worktree remove path",
        "git switch feat/a",
        "git checkout feat/a",
        "ls -la && pwd",
        "ls file",
        "pwd | cat",
        "build",
    ] {
        assert_eq!(
            check(other, false, completed, false, simple),
            verify_at_delivery,
            "{other}"
        );
    }
}

#[test]
fn worktree_blocker_is_a_failed_switch_not_a_successful_query() {
    use crate::tools::Effect;
    let error = "fatal: 'feat/a' is already used by worktree at '/tmp/work tree'\n";
    let receipt = json!({
        "success":false,"exit_code":128,"truncated":false,"stdout":"","stderr":error
    });
    let command = |text: &str| ToolCall {
        name: "run_command".into(),
        call_id: "switch".into(),
        arguments: json!({"command":text}).to_string(),
        status: None,
    };
    let failed = |call: &ToolCall, data: &Value| ToolResult {
        effect: Effect::Command,
        output: ToolOutput::failed(call, data.to_string()),
    };
    for text in [
        "git switch feat/a",
        "git checkout feat/a",
        "git switch 'feat/a'",
        "git checkout \"feat/a\"",
        "git switch feat/a && git status -sb",
    ] {
        let call = command(text);
        let result = failed(&call, &receipt);
        assert!(report::confirmed_blocker(&call, &result));
        assert!(!report::completed_query(&call, &result));
        let mut state = State::default();
        let mut evidence = vec![];
        Evidence::collect(&mut state, &mut evidence, &[call], &[result]);
        assert!(!state.critical && !state.uncertain);
        assert_eq!(json!(evidence)[0]["status"], "failed");
    }

    let call = command("git switch feat/a");
    let mut legacy = receipt.clone();
    legacy["stderr"] = json!("fatal: 'feat/a' is already checked out at '/tmp/work'");
    assert!(report::confirmed_blocker(&call, &failed(&call, &legacy)));
    for malformed in [
        "",
        "-",
        "--force",
        "feat/../x",
        "feat/a;ls",
        "feat/a | cat",
        "$(pwd)",
    ] {
        let other = command(&format!("git switch {malformed}"));
        let mut invalid = receipt.clone();
        invalid["stderr"] = json!(error.replace("feat/a", malformed));
        assert!(!report::confirmed_blocker(
            &other,
            &failed(&other, &invalid)
        ));
    }
    for text in [
        "git switch feat/b",
        "git switch --discard-changes feat/a",
        "git checkout -f feat/a",
        "git switch -c feat/a",
        "git status -sb && git switch feat/a",
        "git switch feat/a; git status -sb",
        "git checkout feat/a || echo ok",
        "git switch feat/a >out",
        "git switch feat/a\ngit status -sb",
        "git worktree remove feat/a",
    ] {
        let other = command(text);
        assert!(
            !report::confirmed_blocker(&other, &failed(&other, &receipt)),
            "{text}"
        );
    }
    for (field, value) in [
        ("truncated", json!(true)),
        ("success", json!(true)),
        ("exit_code", json!(1)),
        ("exit_code", Value::Null),
        ("stdout", json!("another operation")),
        (
            "stderr",
            json!("fatal: 'feat/a' is already used by worktree at 'relative'"),
        ),
        (
            "stderr",
            json!(format!("{error}warning: other operation\n")),
        ),
        ("stderr", json!("fatal: unknown revision")),
    ] {
        let mut invalid = receipt.clone();
        invalid[field] = value;
        assert!(
            !report::confirmed_blocker(&call, &failed(&call, &invalid)),
            "{field}"
        );
    }
    for status in [
        ToolStatus::Unknown,
        ToolStatus::NotExecuted,
        ToolStatus::Completed,
    ] {
        let mut other = failed(&call, &receipt);
        other.output.status = status;
        assert!(!report::confirmed_blocker(&call, &other));
    }
    let mut external = command("git switch feat/a");
    external.arguments = json!({"command":"git switch feat/a","host_access":true}).to_string();
    assert!(!report::confirmed_blocker(
        &external,
        &failed(&external, &receipt)
    ));
    let mut state = State {
        execution_policy: ExecutionPolicy::Supervised,
        ..Default::default()
    };
    let result = failed(&call, &receipt);
    Evidence::collect(&mut state, &mut vec![], &[call], &[result]);
    assert!(state.critical);
}

#[test]
fn scheduling_and_delivery_have_no_global_quota() {
    let mut ctrl = controller();
    assert!(!ctrl.check_finish());
    ctrl.state.critical = true;
    assert!(ctrl.check_finish());
    ctrl.state.planned = true;
    ctrl.state.wake.steps = 1;
    for count in 1..100 {
        ctrl.state.decisions = count;
        ctrl.state.batches = count;
        ctrl.state.last_batch = count - 1;
        assert_eq!(ctrl.cause(false, 0), Some("scheduled_steps"));
        assert_eq!(ctrl.cause(true, 0), Some("finish"));
    }
}

#[test]
fn pending_batch_invalidates_old_checks_without_inventing_results() {
    let mut state = State::default();
    assert!(state.pending_batch(false).is_none());
    let write = state.pending_batch(true).unwrap();
    assert!(write.critical && write.handoff.dirty);
    assert!(!state.critical && !state.handoff.dirty);
    assert!(!write.uncertain && !write.tools_used && write.facts.is_empty());

    state.critical = true;
    state.uncertain = true;
    state.verification = Some(Verification::unverified(&state));
    state.stage = Some(Verification::unverified(&state));
    for changing in [false, true] {
        let pending = state.pending_batch(changing).unwrap();
        assert!(pending.verification.is_none() && pending.stage.is_none());
        assert!(pending.critical && pending.uncertain);
        assert_eq!(pending.handoff.dirty, changing);
    }
    assert!(state.verification.is_some() && state.stage.is_some());
}

#[test]
fn stale_or_uncertain_checks_cannot_prove_delivery() {
    use crate::tools::Effect;
    let call = ToolCall {
        name: "read_file".into(),
        arguments: r#"{"path":"private-path"}"#.into(),
        call_id: "private-call".into(),
        status: None,
    };
    let mut state = State {
        critical: true,
        ..State::default()
    };
    let mut evidence = Vec::new();
    fn assess(state: &State, evidence: &[Evidence], batch: usize) -> Value {
        let claim = json!({"status":"passed","evidence_batches":[batch]});
        json!(Verification::checked(&claim.to_string(), state, evidence).unwrap())
    }
    for (effect, output) in [
        (
            Effect::ReadFile,
            ToolOutput::completed(&call, "private-output"),
        ),
        (Effect::WriteFile, ToolOutput::completed(&call, "written")),
        (
            Effect::ReadFile,
            ToolOutput::completed(&call, "private-output"),
        ),
        (Effect::Other, ToolOutput::unknown(&call, "uncertain")),
        (
            Effect::ReadFile,
            ToolOutput::completed(&call, "private-output"),
        ),
    ] {
        state.batches += 1;
        Evidence::collect(
            &mut state,
            &mut evidence,
            std::slice::from_ref(&call),
            &[ToolResult { effect, output }],
        );
        let status = if matches!(state.batches, 1 | 3) {
            "passed"
        } else {
            "unverified"
        };
        assert_eq!(assess(&state, &evidence, state.batches)["status"], status);
        if state.batches > 1 {
            assert_eq!(assess(&state, &evidence, 1)["status"], "unverified");
        }
        assert!(!json!(state).to_string().contains("private-"));
    }
    assert!(state.uncertain);
    assert!(
        Verification::checked(
            r#"{"status":"passed","evidence_batches":[3],"proof":"private"}"#,
            &state,
            &evidence
        )
        .is_err()
    );
}

#[test]
fn control_protocol_does_not_expose_privileged_actions_or_allow_unknown_fields() {
    for cmd in [
        json!({"action":"approve","reason":"ok"}),
        json!({"action":"redirect","reason":"ok"}),
        json!({"action":"accept","reason":"ok","shell":"echo test"}),
        json!({"action":"ask","message":"x".repeat(801),"reason":"test"}),
        json!({"action":"continue","reason":"test","wake":{"event":"read_history"}}),
    ] {
        assert!(Decision::parse(&cmd.to_string()).is_err());
    }
    let decision = Decision::parse(
        r#"```json
    {"action":"continue","reason":"正常","wake":{"event":"write","steps":4}}
    ```"#,
    )
    .unwrap();
    assert_eq!(decision.wake.event, On::Write);
    assert_eq!(decision.wake.steps, 4);
}

#[test]
fn reports_accept_technical_evidence_but_reject_private_fields_and_invalid_protocol() {
    let path = "services/Notifications/Infrastructure/Adapters/Definitions/Services/notify.proto";
    let query = "SELECT org_id, user_id FROM org_user";
    let input = [
        json!({"role":"user","content":query}),
        json!({"type":"function_call","name":"search_files","arguments":json!({"query":"notify.proto"}).to_string()}),
        json!({"type":"function_call_output","output":json!({"matches":["org_user.sql",query]}).to_string()}),
    ];
    let good = json!({"progress":"notify.proto:11 和 org_user.sql:12","evidence":format!("{path}:11 {query}"),"next":"核对引用"});
    assert!(Report::checked(&good.to_string(), &input).is_ok());
    assert!(Report::feedback(query, &input).is_ok());
    for field in [
        "Authorization: Bearer private",
        "api_key=fixture",
        "data:image/png;base64,binary",
        "ghp_examplestring",
        "encrypted_content",
        "-----BEGIN PRIVATE KEY-----",
        &"AaBb".repeat(20),
        &format!("{path}/{}.sql", "Ab".repeat(40)),
    ] {
        let report = json!({"progress":"核对","evidence":field,"next":"测试"});
        assert!(
            matches!(
                Report::checked(&report.to_string(), &input),
                Err(report::ReportIssue::Sensitive)
            ),
            "{field}"
        );
    }
    let bad = json!({"progress":"done","evidence":"1","next":"test","history":input});
    assert!(matches!(
        Report::checked(&bad.to_string(), &input),
        Err(report::ReportIssue::Format)
    ));
    assert!(Report::checked(r#"{"progress":"","evidence":"1","next":"test"}"#, &[]).is_err());
}

#[test]
fn management_is_scoped_and_allocations_are_bounded() {
    use PermissionMode::*;
    for bad in [
        json!({"action":"assign","message":"x","reason":"x"}),
        json!({"action":"assign","mode":"manual","message":"x","reason":"x","batches":0}),
        json!({"action":"assign","mode":"full","message":"x","reason":"x"}),
        json!({"action":"review","message":"x","reason":"x","batches":0}),
        json!({"action":"review","message":"x","reason":"x","mode":"full","batches":1}),
        json!({"action":"limit","reason":"x"}),
        json!({"action":"restore","reason":"x","mode":"full"}),
        json!({"action":"pause","reason":"x","batches":1}),
    ] {
        assert!(Decision::parse(&bad.to_string()).is_err());
    }
    let review =
        Decision::parse(r#"{"action":"review","message":"x","reason":"check","batches":17}"#)
            .unwrap();
    assert_eq!(review.batches, Some(17));
    for mode in [ReadOnly, Manual, Workspace, Full] {
        let assign = Decision::parse(
            &json!({"action":"assign","mode":mode,"message":"x","reason":"x","batches":25})
                .to_string(),
        )
        .unwrap();
        let limit =
            Decision::parse(&json!({"action":"limit","mode":mode,"reason":"x"}).to_string())
                .unwrap();
        for ceiling in [
            None,
            Some(ReadOnly),
            Some(Manual),
            Some(Workspace),
            Some(Full),
        ] {
            assert_eq!(
                limit.validate(ceiling, Some(ReadOnly)).is_ok(),
                mode <= ceiling.unwrap_or(ReadOnly)
            );
            assert_eq!(
                assign.validate(ceiling, Some(ReadOnly)).is_ok(),
                mode == ReadOnly
            );
        }
    }
}

#[test]
fn stage_uses_only_evidence_after_last_executed_command() {
    use crate::tools::Effect;
    let mut state = State {
        batches: 2,
        ..Default::default()
    };
    let mut evidence = Vec::new();
    let calls = ["read_file", "run_command", "read_file", "run_command"].map(|name| ToolCall {
        call_id: name.into(),
        arguments: "{}".into(),
        name: name.into(),
        status: None,
    });
    let results = [
        ToolResult {
            effect: Effect::ReadFile,
            output: ToolOutput::completed(&calls[0], "old contents"),
        },
        ToolResult {
            effect: Effect::Command,
            output: ToolOutput::completed(&calls[1], "changed"),
        },
        ToolResult {
            effect: Effect::ReadFile,
            output: ToolOutput::completed(&calls[2], "new contents"),
        },
        ToolResult {
            effect: Effect::Command,
            output: ToolOutput::not_executed(&calls[3], "not granted"),
        },
    ];
    Evidence::collect(&mut state, &mut evidence, &calls, &results);
    let receipts = json!(evidence);
    assert_eq!(receipts.as_array().unwrap().len(), 2);
    assert_eq!(receipts[0]["output"], "changed");
    assert_eq!(receipts[1]["output"], "new contents");
    assert!(!receipts.to_string().contains("old contents"));
}

#[test]
fn resource_targets_warn_only_on_measurable_values() {
    let targets: resources::Targets =
        serde_json::from_value(json!({"tokens":12000,"usd":0.03,"seconds":200})).unwrap();
    assert!(!targets.reached(&json!({"usd":null,"tokens":10,"seconds":125})));
    for meter in [
        json!({"usd":0.06}),
        json!({"tokens":12000}),
        json!({"seconds":230}),
    ] {
        assert!(targets.reached(&meter));
    }
    assert!(!resources::Targets::default().enabled());
}

#[test]
fn verification_scope_only_includes_bound_operation_metadata() {
    use crate::tools::Effect;
    let edit = ToolCall {
        name: "edit_file".into(),
        arguments: json!({"path":"sample","new_text":"private body"}).to_string(),
        call_id: "first".into(),
        status: None,
    };
    let check = ToolCall {
        name: "run_command".into(),
        arguments: json!({"command":"check --data"}).to_string(),
        call_id: "second".into(),
        status: None,
    };
    let mut operations = vec![];
    for (i, call, effect) in [(1, &edit, Effect::WriteFile), (2, &check, Effect::Command)] {
        Evidence::record_checks(
            &mut operations,
            i,
            std::slice::from_ref(call),
            &[ToolResult {
                effect,
                output: ToolOutput::completed(
                    call,
                    r#"{"success":true,"exit_code":0,"stdout":"private output"}"#,
                ),
            }],
            "verify using `check --data`",
        );
    }
    assert_eq!(
        operations,
        vec![
            json!({"batch":1,"tool":"edit_file","path":"sample","status":"completed"}),
            json!({"batch":2,"tool":"run_command","matches_quoted_command_in_goal":true,"status":"completed","exit_code":0,"success":true})
        ]
    );
    Evidence::record_checks(
        &mut operations,
        3,
        std::slice::from_ref(&check),
        &[ToolResult {
            effect: Effect::Command,
            output: ToolOutput::completed(&edit, "wrong ID"),
        }],
        "verify using `check --data`",
    );
    assert_eq!(operations.len(), 2);
}

#[test]
fn web_sources_require_matching_receipts_and_complete_links() {
    let url = "https://docs.example.org/news/42";
    let raw = "long text from a protected tool result";
    let input = [
        json!({"type":"function_call","name":"web_search","call_id":"search"}),
        json!({"type":"function_call_output","call_id":"search","output":
            json!({"results":[{"url":url,"snippet":raw}]}).to_string()}),
    ];
    let report =
        |text: &str| json!({"progress":"确认日期","evidence":text,"next":"交付"}).to_string();
    assert!(Report::checked(&report(url), &input).is_ok());
    for invalid in [
        format!("{url}?private=1"),
        format!("{url} {raw}"),
        format!("{url}/other"),
    ] {
        assert!(Report::checked(&report(&invalid), &input).is_err());
    }
    let mut other = input.clone();
    other[0]["name"] = json!("read_file");
    assert!(Report::checked(&report(url), &other).is_ok());
    other[0] = input[0].clone();
    other[1]["call_id"] = json!("wrong");
    assert!(Report::checked(&report(url), &other).is_err());
}
