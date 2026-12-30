//! 使用真实 SQLite 状态转换区分隔离副本与可能已写回的工作区。
use dogo_storage::{SqliteStore, StepKind, StepStart, agent::DEFAULT_AGENT_ID};
use serde_json::json;
use std::path::Path;

#[test]
fn only_unfinished_publication_blocks_recovery_after_pause_or_exit() {
    for crash in [false, true] {
        for merge in [None, Some("started"), Some("completed")] {
            let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
            let agent = DEFAULT_AGENT_ID;
            let chat = store.create(agent, None).unwrap().id;
            let run = store
                .create_run(chat, agent, None, "task", &json!({}))
                .unwrap();
            store.set_run_status(run, "running", None, &[]).unwrap();
            let begin = |kind, name: &str, worker| {
                store
                    .record_step(StepStart {
                        kind,
                        run,
                        agent,
                        name,
                        worker,
                        detail: worker.map(|_| r#"{"staged":true}"#),
                        argument_digest: None,
                        call_id: None,
                    })
                    .unwrap()
            };
            let worker = begin(StepKind::Control, "supervisor_assignment", None);
            store.update_step(worker, "completed", None).unwrap();
            let write = begin(StepKind::Approval, "write_file", Some(worker));
            store
                .start_approved_tool(write, false, "once", None)
                .unwrap();
            if let Some(status) = merge {
                store.update_step(write, "completed", None).unwrap();
                let publish = begin(StepKind::Control, "supervisor_merge", None);
                if status == "completed" {
                    store.update_step(publish, status, None).unwrap();
                }
            }
            if crash {
                store.interrupt_abandoned_runs(&[]).unwrap();
            } else {
                store.set_run_status(run, "paused", None, &[]).unwrap();
            }
            let actions = store.run_actions(run).unwrap();
            assert_eq!(actions[0]["staged"], true);
            assert_eq!(
                actions[0]["status"],
                if merge.is_some() {
                    "completed"
                } else {
                    "interrupted"
                }
            );
            let unknown = merge == Some("started");
            if merge.is_some() {
                assert_eq!(actions[1]["tool"], "supervisor_merge");
                assert_eq!(actions[1]["staged"], false);
                assert_eq!(
                    actions[1]["status"],
                    if unknown { "unknown" } else { "completed" }
                );
            }
            assert_eq!(store.resume_payload(chat, run).unwrap().is_some(), !unknown);
            assert_eq!(store.requeue(chat, run, None).unwrap(), !unknown);
        }
    }
}

#[test]
fn arbitrary_arguments_cannot_make_a_real_write_resumable() {
    let store = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
    let agent = DEFAULT_AGENT_ID;
    let chat = store.create(agent, None).unwrap().id;
    let run = store
        .create_run(chat, agent, None, "task", &json!({}))
        .unwrap();
    let worker = store
        .record_step(StepStart {
            run,
            agent,
            kind: StepKind::Control,
            name: "supervisor_assignment",
            worker: None,
            argument_digest: None,
            call_id: None,
            detail: None,
        })
        .unwrap();
    for (detail, owner) in [
        (r#"{"arguments":{"staged":true}}"#, Some(worker)),
        (r#"{"staged":"true"}"#, Some(worker)),
        (r#"{"staged":1}"#, Some(worker)),
        (r#"{"staged":true}"#, None),
        ("staged", Some(worker)),
    ] {
        store
            .record_step(StepStart {
                kind: StepKind::Tool,
                run,
                agent,
                name: "write_file",
                worker: owner,
                detail: Some(detail),
                argument_digest: None,
                call_id: None,
            })
            .unwrap();
    }
    store.interrupt_abandoned_runs(&[]).unwrap();
    let rows = store.run_records(chat, false, Some(run)).unwrap();
    assert!(
        rows[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .skip(1)
            .all(|s| s["status"] == "unknown")
    );
    assert!(store.resume_payload(chat, run).unwrap().is_none());
}
