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
        since: tokio::time::Instant::now(),
    }
}

#[test]
fn wakes_only_at_safe_boundaries_and_excludes_approval_time() {
    let mut s = controller();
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
fn reports_are_screened_before_becoming_observations() {
    let secret = "private-tool-output";
    let history = [
        json!({"role":"user","content":[{"type":"input_text","text":"private-user-goal"}]}),
        json!({"output":secret}),
        json!({"arguments":"private-file-name"}),
    ];
    for field in [
        secret,
        "private-user-goal",
        "private-file-name",
        "private-profile",
        "private-acceptance",
        "previous-round-goal",
        "data:image/png;base64,binary",
        "private-review-file",
    ] {
        let report =
            json!({"progress":"parsing","evidence":format!("copied: {field}"),"next":"test"});
        assert!(
            Report::checked(
                &report.to_string(),
                &[
                    "private-profile",
                    "private-acceptance",
                    "previous-round-goal"
                ],
                &history,
                &[json!({"output":"private-review-file"})]
            )
            .is_err()
        );
    }
    let good =
        json!({"progress":"确认一项通过","evidence":"步骤 12","next":"独立验证","blocked":false});
    assert!(Report::checked(&good.to_string(), &["private-profile"], &history, &[]).is_ok());
    let bad = json!({"progress":"done","evidence":"1","next":"test","history":history});
    assert!(Report::checked(&bad.to_string(), &[], &[], &[]).is_err());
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
