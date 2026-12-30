use super::*;
use crate::{StepKind, StepStart, conversation::TurnMessages};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn open(&self) -> SqliteStore {
        SqliteStore::open(&self.0.join("state.db"), "test").unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn policy_is_editable_versioned_and_rejects_invalid_replacements() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let path = dir.0.join("supervisor/POLICY.md");
    assert!(path.exists());
    let first = store.supervisor_policy()?;
    assert_eq!(first["enabled"], true);
    assert!(first.get("interval_steps").is_none());
    let edit = "---\r\nenabled: false\r\nreflection: false\r\n---\r\n手动禁用";
    fs::write(&path, edit).unwrap();
    let second = store.supervisor_policy()?;
    assert_eq!(second["text"], "手动禁用");
    assert_eq!(second["enabled"], false);
    assert_eq!(second["reflection"], false);
    assert_ne!(first["version"], second["version"]);
    assert!(
        dir.0
            .join(format!(
                "supervisor/history/{}.md",
                first["version"].as_str().unwrap()
            ))
            .exists()
    );
    for invalid in [
        "不是策略",
        "---\nunknown: 7\n---\n正文",
        "---\nmax_decisions: 0\n---\n正文",
        "---\ninterval_secs: -1\n---\n正文",
        "---\nrepeat_batches: 7\n---\n正文",
        "---\nfailure_batches: 4\n---\n正文",
        "---\nenabled: true\nenabled: false\n---\n正文",
    ] {
        fs::write(&path, invalid).unwrap();
        let policy = store.supervisor_policy()?;
        assert_eq!(policy["enabled"], false);
        assert_eq!(policy["version"], second["version"]);
        assert!(policy["error"].is_string());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    drop(store);
    assert_eq!(dir.open().supervisor_policy()?["enabled"], false);
    Ok(())
}

#[test]
fn no_policy_writes_inside_repo_in_memory_or_via_symlinks() -> Result<()> {
    let memory = SqliteStore::open(Path::new(":memory:"), "test")?;
    assert_eq!(memory.supervisor_policy()?["enabled"], false);
    let repo = Fixture::new();
    fs::create_dir(repo.0.join(".git")).unwrap();
    assert_eq!(repo.open().supervisor_policy()?["enabled"], false);
    assert!(!repo.0.join("supervisor").exists());
    let linked = Fixture::new();
    let external = Fixture::new();
    std::os::unix::fs::symlink(&external.0, linked.0.join("supervisor")).unwrap();
    let policy = linked.open().supervisor_policy()?;
    assert_eq!(policy["enabled"], false);
    assert!(policy["error"].is_string());
    assert_eq!(fs::read_dir(&external.0).unwrap().count(), 0);
    Ok(())
}

#[test]
fn snapshots_restore_and_events_are_atomic_and_cascade_with_run() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "问题", &json!({}))?;
    store.supervisor_record(run, &json!({"cursor":1}), &json!({"action":"wait"}))?;
    store.supervisor_record(run, &json!({"cursor":2}), &Value::Null)?;
    store.test_connection().execute_batch("CREATE TEMP TRIGGER reject_event BEFORE INSERT ON supervisor_events BEGIN SELECT raise(ABORT,'reject'); END;")?;
    assert!(
        store
            .supervisor_record(run, &json!({"cursor":3}), &json!({"action":"pause"}))
            .is_err()
    );
    drop(store);
    let store = dir.open();
    assert_eq!(store.supervisor_state(run)?, Some(json!({"cursor":2})));
    assert_eq!(
        store
            .test_connection()
            .query_row("SELECT count(*) FROM supervisor_events", [], |r| r
                .get::<_, i64>(0))?,
        1
    );
    store.delete(chat)?;
    assert!(store.supervisor_state(run)?.is_none());
    assert!(
        !store
            .test_connection()
            .prepare("SELECT 1 FROM supervisor_events")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn review_uses_only_finished_runs_public_material_and_candidate_never_edits_policy() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "修复提问", &json!({}))?;
    let initial = store.supervisor_policy()?;
    let version = initial["version"].as_str().unwrap();
    assert!(store.supervisor_review(run)?.is_none());
    assert!(store.supervisor_candidate(run, version, "建议").is_err());
    store.supervisor_record(
        run,
        &json!({"data":"private-state"}),
        &json!({"event":"decision", "action":"continue", "prompt":"private-prompt"}),
    )?;
    store.append_steering(run, 1, None, "先定位", &[])?;
    for (name, kind, result) in [
        ("read_file", StepKind::Tool, "evidence"),
        (
            "run_command",
            StepKind::Tool,
            "data:application/pdf;base64,private-image",
        ),
        ("read_memory", StepKind::Tool, "private-memory"),
        ("model", StepKind::Model, "private-model"),
    ] {
        let step = store.record_step(StepStart {
            run,
            agent: 1,
            kind,
            name,
            call_id: Some("x"),
            detail: Some("private-approval"),
            worker: None,
            argument_digest: None,
        })?;
        store.update_step(step, "completed", Some(result))?;
    }
    let (_, checkpoint) = store.read_messages(chat)?;
    store.save_turn(TurnMessages{conversation_id:chat,messages:&[
        json!({"role":"user","content":"修复提问"}),
        json!({"type":"reasoning","content":"private-reasoning"}),
        json!({"role":"assistant","content":[{"type":"output_text","text":"已定位"},{"type":"reasoning","text":"private-extra"}]})
    ]},checkpoint,1,run)?;
    let other = store.create_run(chat, 1, None, "private-other-run", &json!({}))?;
    let (history, checkpoint) = store.read_messages(chat)?;
    let mut messages: Vec<_> = history.into_iter().map(|item| item.payload).collect();
    messages.push(json!({"role":"user","content":"private-other-run"}));
    messages.push(json!({"role":"assistant","content":"private-next-answer"}));
    store.save_turn(
        TurnMessages {
            conversation_id: chat,
            messages: &messages,
        },
        checkpoint,
        1,
        other,
    )?;
    let review = store.supervisor_review(run)?.unwrap();
    assert_eq!(review["input"], "修复提问");
    assert_eq!(review["answer"], "已定位");
    assert_eq!(review["supplements"], json!(["先定位"]));
    assert_eq!(review["tools"][0]["result"], "evidence");
    assert_eq!(review["events"][0]["action"], "continue");
    assert!(!review.to_string().contains("private-"));
    let path = dir.0.join("supervisor/POLICY.md");
    fs::write(&path, "---\nenabled: false\n---\n手动禁用").unwrap();
    store.supervisor_candidate(run, version, "待验证的做法")?;
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "---\nenabled: false\n---\n手动禁用"
    );
    let candidate = fs::read_dir(dir.0.join("supervisor/candidates"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(
        fs::read_to_string(candidate.path())
            .unwrap()
            .contains(version)
    );
    store
        .test_connection()
        .execute("UPDATE runs SET detached=1 WHERE id=?", [run])?;
    assert!(store.supervisor_review(run)?.is_none());
    assert!(
        store
            .supervisor_candidate(run, version, "已经换到其他项目")
            .is_err()
    );
    Ok(())
}

#[test]
fn similar_decisions_match_visible_conditions_without_replaying_other_runs() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let decision = |tool: &str, action: &str| {
        json!({"event":"decision","policy":"v1",
        "observation":{"cause":"failures","tools":[{"tool":tool,"status":"failed"}]},
        "action":action,"reason":"private-rationale"})
    };
    let prior = store.create_run(chat, 1, None, "private-run", &json!({}))?;
    for name in ["read_file", "read_file", "run_command"] {
        store.supervisor_record(prior, &json!({}), &decision(name, "redirect"))?;
    }
    let run = store.create_run(chat, 1, None, "current", &json!({}))?;
    store.supervisor_record(run, &json!({}), &decision("read_file", "ask"))?;
    store
        .test_connection()
        .execute("UPDATE runs SET status='failed' WHERE id=?", [run])?;
    assert_eq!(
        store.supervisor_review(run)?.unwrap()["similar_decisions"],
        json!([])
    );
    store
        .test_connection()
        .execute("UPDATE runs SET status='succeeded' WHERE id=?", [prior])?;
    assert_eq!(
        store.supervisor_review(run)?.unwrap()["similar_decisions"],
        json!([{
            "cause":"failures","tool":"read_file","outcome":"failed","action":"redirect","groups_key":null,"groups_changed":0,
            "adjustment":{"switch":0,"effort":null,"compression":null},
            "policy":"v1","runs":1,"failed_runs":0,"critical":0,"depth":0,"verified":0,
            "failed_verification":0,"unverified":1,"passed_after":0,"new_failures":0,"corrections":0,"rework_after":1,"extra_calls":0
        }])
    );
    Ok(())
}

#[test]
fn evaluates_followup_outcomes_against_matching_non_intervention() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let signal = |action: &str, depth: i64, version: &str| {
        json!({
            "event":if action=="observe" {"observation"} else {"decision"},
            "action":action, "policy":version, "expected":"private-expectation",
            "observation":{"cause":"failures","failures":depth,"critical":true,
            "tools":[{"tool":"read_file","status":"failed"}]}
        })
    };
    let step = |run, kind, name: &str, status: &str| -> Result<i64> {
        let id = store.record_step(StepStart {
            run,
            agent: 1,
            kind,
            name,
            call_id: None,
            detail: None,
            worker: None,
            argument_digest: None,
        })?;
        store.update_step(id, status, None)?;
        Ok(id)
    };
    let prior = store.create_run(chat, 1, None, "private-previous", &json!({}))?;
    store.task_context(prior, "model-A")?.unwrap();
    store.supervisor_record(prior, &json!({}), &signal("observe", 1, "v1"))?;
    step(prior, StepKind::Tool, "read_file", "failed")?;
    store.set_run_status(prior, "succeeded", None, &[])?;
    let correction = store.create_run(
        chat,
        1,
        None,
        "private-correction",
        &json!({
            "task_id":prior,"previous_run":prior,"correction":true
        }),
    )?;
    store.set_run_status(correction, "succeeded", None, &[])?;
    let mismatched = store.create_run(chat, 1, None, "other condition", &json!({}))?;
    store.supervisor_record(mismatched, &json!({}), &signal("stop", 3, "v1"))?;
    store.set_run_status(mismatched, "failed", None, &[])?;

    let second = store.create_run(chat, 1, None, "private-second", &json!({}))?;
    let decision = step(
        second,
        StepKind::Control,
        "supervisor_decision",
        "completed",
    )?;
    store.add_usage(decision, "test", "A", &json!({"tokens":50}))?;
    store.supervisor_record(second, &json!({}), &signal("redirect", 1, "v2"))?;
    let verified = step(
        second,
        StepKind::Control,
        "executor_verification",
        "completed",
    )?;
    store.add_usage(verified, "test", "A", &json!({"tokens":20}))?;
    store.supervisor_record(
        second,
        &json!({"state":{"verification":{"status":"passed"}}}),
        &json!({"event":"verification","status":"passed","evidence_batches":[2]}),
    )?;
    store.set_run_status(second, "succeeded", None, &[])?;
    let run = store.create_run(chat, 1, None, "today", &json!({}))?;
    store.supervisor_record(run, &json!({}), &signal("redirect", 1, "v3"))?;
    store.set_run_status(run, "succeeded", None, &[])?;
    let review = store.supervisor_review(run)?.unwrap();
    let results = review["similar_decisions"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    let observe = results.iter().find(|d| d["action"] == "observe").unwrap();
    assert_eq!(observe["corrections"], 1);
    assert_eq!(observe["new_failures"], 1);
    assert_eq!(observe["verified"], 0);
    let changed = results.iter().find(|d| d["action"] == "redirect").unwrap();
    assert_eq!(changed["verified"], 1);
    assert_eq!(changed["passed_after"], 1);
    assert_eq!(changed["extra_calls"], 2);
    assert_eq!(changed["new_failures"], 0);
    assert!(!review["similar_decisions"].to_string().contains("private-"));
    Ok(())
}

#[test]
fn v5_to_v6_keeps_ordinary_messages_and_an_unmodified_private_backup() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "initial", &json!({"message":"initial"}))?;
    store.open_checkpoint(run, "model-A", 0)?;
    store.set_run_status(run, "paused", None, &[])?;
    store
        .test_connection()
        .execute_batch("DROP TABLE task_rounds; PRAGMA user_version=5;")?;
    drop(store);
    for _ in 0..2 {
        let store = dir.open();
        let task = store.latest_task(chat)?.unwrap();
        assert_eq!(task["id"], run);
        assert_eq!(task["status"], "paused");
        assert_eq!(task["goal"], "initial");
        assert!(store.task_context(run, "model-B")?.is_none());
        assert!(store.task_context(run, "model-A")?.is_some());
    }
    let mut dirs = fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-v6-"));
    let copy = dirs.next().unwrap().path().join("dogoharness.sqlite3");
    assert!(dirs.next().is_none());
    let prior = Connection::open_with_flags(copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_eq!(
        prior.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        5
    );
    assert!(!prior.table_exists(None, "task_rounds")?);
    Ok(())
}

#[test]
fn v7_keeps_user_policy_text_and_restricts_previously_pinned_skills() -> Result<()> {
    let dir = Fixture::new();
    let path = dir.0.join("supervisor/POLICY.md");
    let store = dir.open();
    let old = "---\r\nenabled: false\r\ninterval_steps: 8\r\nmax_decisions: 4\r\n---\r\n用户正文\r\non_finish: 保留\r\n";
    fs::write(&path, old).unwrap();
    store.test_connection().execute_batch(r#"UPDATE agents SET preferences='{"history_turns":3,"context_kib":20,"summarize":true,"skill_mode":"pinned","skills":["qa"],"history_mode":"current"}';
    PRAGMA user_version=6;"#)?;
    drop(store);
    for _ in 0..2 {
        let store = dir.open();
        let prefs = serde_json::to_value(store.agent(1)?.settings.preferences).unwrap();
        assert_eq!(
            prefs,
            json!({"effort":"","skill_mode":"selected","skills":["qa"],"history_mode":"current"})
        );
        assert_eq!(store.supervisor_policy()?["enabled"], false);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "---\r\nenabled: false\r\n---\r\n用户正文\r\non_finish: 保留\r\n"
        );
    }
    assert_eq!(
        fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("pre-v7-"))
            .count(),
        1
    );
    assert!(
        fs::read_dir(dir.0.join("supervisor/history"))
            .unwrap()
            .flatten()
            .any(|e| fs::read_to_string(e.path()).is_ok_and(|text| text == old))
    );
    Ok(())
}

#[test]
fn review_distinguishes_resource_changes_without_sharing_model_names() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let mut current = 0;
    for change in [
        Value::Null,
        json!({"model":"private-alt","effort":"high","compression":{"mode":"summary"}}),
        Value::Null,
    ] {
        current = store.create_run(chat, 1, None, "private", &json!({}))?;
        store.supervisor_record(current,&json!({}),&json!({
            "event":"decision","policy":"v1","observation":{"cause":"context_pressure","resources":{"model":"private-original"}},
            "action":"continue","resources":change
        }))?;
        store.set_run_status(current, "succeeded", None, &[])?;
    }
    let review = store.supervisor_review(current)?.unwrap();
    let groups = review["similar_decisions"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().any(|g|g["adjustment"]==json!({"switch":1,"effort":"high","compression":"summary"})));
    assert!(!review["similar_decisions"].to_string().contains("private-"));
    Ok(())
}

#[test]
fn compares_group_choices_without_leaking_other_projects_or_charging_experiments() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let mut current = 0;
    for skill in ["private-left", "private-right", "private-right", "current"] {
        current = store.create_run(chat, 1, None, skill, &json!({}))?;
        store.supervisor_record(current, &json!({}), &json!({
            "event":"decision","policy":"v2","action":"assign",
            "observation":{"cause":"first_tools","tools":[{"tool":"read_file","status":"completed"}]},
            "groups":{"tools":["read_file","load_skill"],"skills":[skill]}}))?;
        let step = store.record_step(StepStart {
            run: current,
            agent: 1,
            kind: StepKind::Control,
            name: "supervisor_experiment",
            call_id: None,
            detail: None,
            worker: None,
            argument_digest: None,
        })?;
        store.update_step(step, "completed", None)?;
        store.add_usage(step, "test", "A", &json!({"tokens":51}))?;
        assert_eq!(
            store.supervisor_experiment_meter(current, step)?["tokens"],
            51
        );
        store.set_run_status(current, "succeeded", None, &[])?;
    }
    let review = store.supervisor_review(current)?.unwrap();
    let groups = review["similar_decisions"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    assert_eq!(review["usage"]["requests"], 0);
    assert_ne!(
        experience::fingerprint(&json!({}), &json!([{"skills":["qa"]}])),
        experience::fingerprint(&json!({}), &json!([{"skills":["build"]}]))
    );
    assert_eq!(groups[0]["runs"], 2);
    assert_ne!(groups[0]["groups_key"], groups[1]["groups_key"]);
    assert_eq!(review["events"][0]["groups"]["skills"], json!(["current"]));
    assert_eq!(
        review["events"][0]["groups_key"],
        review["experience"][0]["groups_key"]
    );
    assert!(groups.iter().all(|v| v["extra_calls"] == 0));
    assert!(!review.to_string().contains("private-"));
    Ok(())
}

#[test]
fn experiment_claim_requires_current_finished_policy_and_never_replays_or_overwrites() -> Result<()>
{
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "test", &json!({}))?;
    let policy = store.supervisor_policy()?;
    let version = policy["version"].as_str().unwrap();
    store.supervisor_record(run, &json!({"policy":policy}), &Value::Null)?;
    let folder = dir.0.join("supervisor/experiments");
    fs::create_dir(&folder).unwrap();
    let next = folder.join("NEXT.md");
    fs::write(&next, "new strategy").unwrap();
    let seed = json!({"requests":0});
    assert!(
        store
            .claim_supervisor_experiment(run, version, &seed)?
            .is_none()
    );
    store.set_run_status(run, "succeeded", None, &[])?;
    assert!(
        store
            .claim_supervisor_experiment(run, "other", &seed)?
            .is_none()
    );
    let (mut claim, baseline, candidate) = store
        .claim_supervisor_experiment(run, version, &seed)?
        .unwrap();
    let id = claim.id;
    let report = folder.join(format!("{id}.json"));
    let read = || serde_json::from_slice::<Value>(&fs::read(&report).unwrap()).unwrap();
    assert_eq!(read()["requests"], 0);
    assert_eq!(read()["run"], run);
    assert_eq!(read()["baseline_version"], version);
    assert_eq!(read()["complete"], false);
    assert!(read()["metering"].as_str().unwrap().contains("已返回"));
    assert_eq!(baseline, policy["text"]);
    assert_eq!(candidate, "new strategy");
    assert!(!next.exists());
    assert_eq!(
        fs::read_to_string(folder.join(format!("{id}.md"))).unwrap(),
        candidate
    );
    assert!(
        store
            .claim_supervisor_experiment(run, version, &seed)?
            .is_none()
    );
    store.save_supervisor_experiment(&mut claim, &json!({"requests":1}), false)?;
    assert_eq!(read()["requests"], 1);
    assert_eq!(read()["complete"], false);
    fs::write(&report, "edited by user").unwrap();
    assert!(
        store
            .save_supervisor_experiment(&mut claim, &seed, true)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&report).unwrap(), "edited by user");
    fs::write(&next, "another strategy").unwrap();
    let (mut second, _, _) = store
        .claim_supervisor_experiment(run, version, &seed)?
        .unwrap();
    store.save_supervisor_experiment(&mut second, &json!({"requests":2}), true)?;
    assert!(
        store
            .save_supervisor_experiment(&mut second, &seed, false)
            .is_err()
    );
    assert_eq!(policy, store.supervisor_policy()?);
    drop(store);
    let store = dir.open();
    assert!(
        store
            .claim_supervisor_experiment(run, version, &seed)?
            .is_none()
    );
    let policy_path = dir.0.join("supervisor/POLICY.md");
    let original = fs::read(&policy_path).unwrap();
    for changed in [
        "malformed",
        "---\nenabled: false\n---\ndisabled",
        "---\nreflection: false\n---\nreview suspended",
        "---\n---\nother baseline",
    ] {
        fs::write(&policy_path, changed).unwrap();
        assert!(!store.supervisor_experiment_active(run, version)?);
    }
    fs::write(&policy_path, original).unwrap();
    assert!(store.supervisor_experiment_active(run, version)?);
    fs::write(&next, "third strategy").unwrap();
    let (mut third, _, _) = store
        .claim_supervisor_experiment(run, version, &seed)?
        .unwrap();
    std::os::unix::fs::symlink(dir.0.join("supervisor/POLICY.md"), &next).unwrap();
    assert!(
        store
            .claim_supervisor_experiment(run, version, &seed)
            .is_err()
    );
    assert_eq!(policy, store.supervisor_policy()?);
    store
        .test_connection()
        .execute("UPDATE runs SET detached=1 WHERE id=?", [run])?;
    assert!(!store.supervisor_experiment_active(run, version)?);
    assert!(
        store
            .save_supervisor_experiment(&mut third, &seed, true)
            .is_err()
    );
    Ok(())
}

#[test]
fn group_baseline_distinguishes_reuse_from_deliberate_intervention() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let mut current = 0;
    let groups = json!({"tools":["read_file"],"skills":[]});
    for (action, changed) in [
        ("continue", false),
        ("continue", true),
        ("observe", false),
        ("continue", false),
    ] {
        current = store.create_run(chat, 1, None, "compare", &json!({}))?;
        let mut state = json!({"policy":{"version":"v1"},"state":{"groups":groups}});
        let mut event = json!({"event":"observation","action":action,"policy":"v1",
            "observation":{"cause":"failures","tools":[{"tool":"read_file","status":"failed"}]}});
        if action != "observe" {
            event["event"] = json!("decision");
            event["groups"] = groups.clone();
            event["groups_changed"] = json!(changed);
        }
        store.supervisor_record(current, &state, &event)?;
        state["state"]["verification"] = json!({"status":"passed"});
        store.supervisor_record(
            current,
            &state,
            &json!({"event":"verification","status":"passed"}),
        )?;
        store.set_run_status(current, "succeeded", None, &[])?;
        assert_eq!(
            store.latest_task(chat)?.unwrap()["experience"]["verified_after_intervention"],
            changed
        );
    }
    let review = store.supervisor_review(current)?.unwrap();
    let samples = review["similar_decisions"].as_array().unwrap();
    assert_eq!(samples.len(), 3);
    assert!(
        samples
            .iter()
            .all(|v| v["groups_key"] == review["experience"][0]["groups_key"])
    );
    assert_eq!(
        samples.iter().filter(|v| v["groups_changed"] == 1).count(),
        1
    );
    Ok(())
}

fn recorded_step(
    store: &SqliteStore,
    run: i64,
    kind: StepKind,
    name: &str,
    status: &str,
) -> Result<i64> {
    let step = store.record_step(StepStart {
        run,
        agent: 1,
        kind,
        name,
        call_id: None,
        detail: None,
        worker: None,
        argument_digest: None,
    })?;
    store.update_step(step, status, None)?;
    Ok(step)
}

#[test]
fn stalled_signals_match_only_the_same_repeat_depth() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let record = |run, repeat, action| {
        store.supervisor_record(
            run,
            &json!({}),
            &json!({
                "event":if action == "observe" {"observation"} else {"decision"},
                "policy":"v1","action":action,
                "observation":{"cause":"stalled","repeat":repeat,"critical":true,
                    "tools":[{"tool":"edit_file","status":"completed"}]}
            }),
        )
    };
    let prior = store.create_run(chat, 1, None, "prior", &json!({}))?;
    record(prior, 1, "continue")?;
    record(prior, 2, "redirect")?;
    record(prior, 3, "observe")?;
    store.set_run_status(prior, "succeeded", None, &[])?;
    let other = store.create_run(chat, 1, None, "other", &json!({}))?;
    record(other, 5, "observe")?;
    store.set_run_status(other, "failed", None, &[])?;
    let run = store.create_run(chat, 1, None, "current", &json!({}))?;
    for (repeat, action) in [(1, "ask"), (2, "continue"), (3, "observe")] {
        record(run, repeat, action)?;
    }
    store.set_run_status(run, "succeeded", None, &[])?;
    let review = store.supervisor_review(run)?.unwrap();
    let samples = review["similar_decisions"].as_array().unwrap();
    assert_eq!(samples.len(), 3);
    for (i, action) in ["continue", "redirect", "observe"].into_iter().enumerate() {
        let depth = i + 1;
        assert_eq!(review["experience"][i]["depth"], depth);
        let sample = samples.iter().find(|v| v["depth"] == depth).unwrap();
        assert_eq!(sample["action"], action);
        assert_eq!(sample["runs"], 1);
    }
    Ok(())
}

#[test]
fn interleaved_runs_use_the_next_same_run_judgment_as_the_boundary() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let a = store.create(1, None)?.id;
    let b = store.create(1, None)?.id;
    let prior = store.create_run(a, 1, None, "prior", &json!({}))?;
    let current = store.create_run(b, 1, None, "current", &json!({}))?;
    let control = |run, name: &str| -> Result<()> {
        let step = recorded_step(&store, run, StepKind::Control, name, "completed")?;
        store.add_usage(step, "test", "A", &json!({"tokens":1}))
    };
    let decide = |run, cause: &str, action: &str| -> Result<()> {
        control(run, "supervisor_decision")?;
        store.supervisor_record(
            run,
            &json!({}),
            &json!({
                "event":"decision","policy":"v1","action":action,
                "observation":{"batch":1,"cause":cause}
            }),
        )
    };
    store.set_run_status(prior, "running", None, &[])?;
    decide(prior, "first_tools", "ask")?;
    store.set_run_status(current, "running", None, &[])?;
    decide(current, "first_tools", "ask")?;
    control(current, "supervisor_report")?;
    store.supervisor_record(current, &json!({}), &json!({"event":"report"}))?;
    decide(current, "requested_report", "continue")?;
    store.set_run_status(current, "succeeded", None, &[])?;
    let review = || store.supervisor_review(current).unwrap().unwrap();
    assert_eq!(review()["similar_decisions"], json!([]));
    // 同批追问在另一个会话结束后才收到回复。第二次决定只负责关闭第一次决定的窗口。
    control(prior, "supervisor_report")?;
    store.supervisor_record(prior, &json!({}), &json!({"event":"report"}))?;
    decide(prior, "requested_report", "redirect")?;
    recorded_step(&store, prior, StepKind::Tool, "read_file", "failed")?;
    control(prior, "executor_verification")?;
    store.supervisor_record(
        prior,
        &json!({}),
        &json!({"event":"verification","status":"passed"}),
    )?;
    store.set_run_status(prior, "succeeded", None, &[])?;
    let own = store.supervisor_review(prior)?.unwrap();
    let first = &own["experience"][0];
    assert_eq!(first["extra_calls"], 2);
    assert_eq!(first["rework_after"], 1);
    assert_eq!(first["new_failures"], 0);
    assert_eq!(first["passed_after"], 0);
    let second = &own["experience"][1];
    assert_eq!(second["extra_calls"], 2);
    assert_eq!(second["new_failures"], 1);
    assert_eq!(second["passed_after"], 1);
    let other = review();
    let samples = other["similar_decisions"].as_array().unwrap();
    assert_eq!(samples.len(), 1);
    for key in [
        "cause",
        "action",
        "extra_calls",
        "new_failures",
        "passed_after",
        "rework_after",
    ] {
        assert_eq!(samples[0][key], first[key], "{key}");
    }
    Ok(())
}

#[test]
fn same_batch_guard_does_not_claim_the_preceding_stage_call() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "verify", &json!({}))?;
    for (name, event) in [
        (
            "supervisor_decision",
            json!({"event":"decision","action":"verify"}),
        ),
        ("executor_stage", json!({"event":"stage"})),
    ] {
        let step = recorded_step(&store, run, StepKind::Control, name, "completed")?;
        store.add_usage(step, "test", "A", &json!({"tokens":1}))?;
        store.supervisor_record(run, &json!({}), &event)?;
    }
    store.supervisor_record(
        run,
        &json!({}),
        &json!({
            "event":"guard","action":"pause","observation":{"cause":"stalled","repeat":0}
        }),
    )?;
    store.set_run_status(run, "paused", None, &[])?;
    assert!(store.supervisor_review(run)?.is_none());
    assert!(store.requeue(chat, run, None)?);
    store.set_run_status(run, "running", None, &[])?;
    store.set_run_status(run, "succeeded", None, &[])?;
    let own = store.supervisor_review(run)?.unwrap();
    assert_eq!(own["experience"][0]["extra_calls"], 2);
    assert_eq!(own["experience"][1]["extra_calls"], 0);
    Ok(())
}

#[test]
fn latest_twelve_judgments_retain_their_outcomes_and_earlier_matching_conditions() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let prior = store.create_run(chat, 1, None, "prior", &json!({}))?;
    let signal = |i| {
        json!({"policy":"same","event":match i {14=>"observation",15=>"guard",_=>"decision"},
        "action":match i {5|10=>"redirect",14=>"observe",15=>"pause",_=>"continue"},
        "observation":{"cause":"failures","failures":i}})
    };
    store.supervisor_record(prior, &json!({}), &signal(0))?;
    store.set_run_status(prior, "succeeded", None, &[])?;
    let run = store.create_run(chat, 1, None, "current", &json!({}))?;
    for i in 0..16 {
        if i < 14 {
            let control = recorded_step(
                &store,
                run,
                StepKind::Control,
                "supervisor_decision",
                "completed",
            )?;
            store.add_usage(control, "fixture", "m", &json!({"tokens":1}))?;
        }
        store.supervisor_record(run, &json!({}), &signal(i))?;
        let status = if i % 2 == 0 { "failed" } else { "completed" };
        recorded_step(&store, run, StepKind::Tool, "read_file", status)?;
        if i % 4 == 0 {
            let check = recorded_step(
                &store,
                run,
                StepKind::Control,
                "executor_verification",
                "completed",
            )?;
            store.add_usage(check, "fixture", "m", &json!({"tokens":1}))?;
            store.supervisor_record(
                run,
                &json!({}),
                &json!({"event":"verification","status":"passed"}),
            )?;
        }
        // 间隔事件不应计入十二次判断，也不应影响相邻窗口的归属。
        store.supervisor_record(
            run,
            &json!({}),
            &json!({"event":"report","report":{"blocked":i==1}}),
        )?;
    }
    store.set_run_status(run, "succeeded", None, &[])?;
    let review = store.supervisor_review(run)?.unwrap();
    assert_eq!(review["similar_decisions"][0]["depth"], 0);
    assert_eq!(review["obstacles"]["failures"], 15);
    assert_eq!(review["obstacles"]["blocked"], 1);
    assert_eq!(review["obstacles"]["failed"], 8);
    let results = review["experience"].as_array().unwrap();
    assert_eq!(results.len(), 12);
    for (i, outcome) in (4..16).zip(results) {
        assert_eq!(outcome["depth"], i);
        assert_eq!(outcome["new_failures"], i32::from(i % 2 == 0));
        assert_eq!(outcome["passed_after"], i32::from(i % 4 == 0));
        assert_eq!(outcome["rework_after"], i32::from(matches!(i, 4 | 9)));
        assert_eq!(
            outcome["extra_calls"],
            i32::from(i < 14) + i32::from(i % 4 == 0)
        );
    }
    Ok(())
}

#[test]
fn pause_reason_expires_on_resume_and_preserves_latest_fallback() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "check", &json!({}))?;
    let pause = |message: &str| {
        store.supervisor_record(
            run,
            &json!({"policy":{"version":"v1"}}),
            &json!({"event":"decision","action":"pause","reason":"等待授权","message":message}),
        )
    };
    let snapshot = || store.latest_task(chat).unwrap().unwrap();
    pause("请核对操作结果")?;
    assert!(snapshot()["pause_reason"].is_null());
    store.set_run_status(run, "paused", None, &[])?;
    assert_eq!(snapshot()["pause_reason"], "请核对操作结果");
    store.set_run_status(run, "running", None, &[])?;
    assert!(snapshot()["pause_reason"].is_null());
    recorded_step(&store, run, StepKind::Model, "model", "completed")?;
    store.set_run_status(run, "paused", None, &[])?;
    assert!(snapshot()["pause_reason"].is_null());
    pause("")?;
    assert_eq!(snapshot()["pause_reason"], "等待授权");
    Ok(())
}

#[test]
fn stage_calls_and_verification_are_separate_and_latest_receipt_must_pass() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "check", &json!({}))?;
    let snapshot = || store.latest_task(chat).unwrap().unwrap()["experience"].clone();
    for (kind, name) in [
        (StepKind::Control, "executor_stage"),
        (StepKind::Control, "executor_verification"),
        (StepKind::Control, "supervisor_decision"),
        (StepKind::Control, "supervisor_experiment"),
        (StepKind::Model, "executor_stage"),
    ] {
        let step = recorded_step(&store, run, kind, name, "completed")?;
        store.add_usage(step, "fixture", "m", &json!({"tokens":1}))?;
    }
    let state = |status: &str| json!({"policy":{"version":"v1"},"state":{"verification":{"status":status}}});
    let passed = json!({"event":"verification","status":"passed"});
    store.supervisor_record(run, &state("passed"), &passed)?;
    store.supervisor_record(
        run,
        &state("passed"),
        &json!({"event":"decision","action":"verify"}),
    )?;
    store.supervisor_record(
        run,
        &state("passed"),
        &json!({"event":"stage","stage":{"status":"passed"}}),
    )?;
    assert_eq!(snapshot()["extra_calls"], 3);
    assert_eq!(snapshot()["verified_after_intervention"], false);
    store.supervisor_record(run, &state("passed"), &passed)?;
    assert_eq!(snapshot()["verified_after_intervention"], true);
    for status in ["unverified", "failed"] {
        store.supervisor_record(run, &state(status), &Value::Null)?;
        assert_eq!(snapshot()["verified_after_intervention"], false);
    }
    Ok(())
}

#[test]
fn active_limit_reason_follows_the_task_and_clears_on_restore() -> Result<()> {
    let dir = Fixture::new();
    let store = dir.open();
    let chat = store.create(1, None)?.id;
    let run = store.create_run(chat, 1, None, "restrict", &json!({}))?;
    store.task_context(run, "model")?.unwrap();
    let snapshot = || store.latest_task(chat).unwrap().unwrap();
    store.task_supervisor_off(run, "已关闭")?;
    assert_eq!(snapshot()["supervisor_reason"], "已关闭");
    let state = json!({"policy":{"version":"v1"},"state":{"limit":"read_only","limit_reason":"先复核写入结果"}});
    store.supervisor_record(run, &state, &json!({"event":"decision","action":"limit"}))?;
    assert_eq!(snapshot()["supervisor_reason"], "先复核写入结果");
    store.set_run_status(run, "succeeded", None, &[])?;
    let next = store.create_run(
        chat,
        1,
        None,
        "continue",
        &json!({"task_id":run,"previous_run":run}),
    )?;
    let inherited = store.task_inheritance(next)?.unwrap();
    assert_eq!(inherited["limit"], "read_only");
    assert_eq!(inherited["limit_reason"], "先复核写入结果");
    store.supervisor_record(next, &state, &Value::Null)?;
    assert_eq!(snapshot()["supervisor_reason"], "先复核写入结果");
    store.supervisor_record(
        next,
        &json!({"policy":{"version":"v1"},"state":{"limit":null}}),
        &json!({"event":"decision","action":"restore"}),
    )?;
    assert!(snapshot()["supervisor_reason"].is_null());
    Ok(())
}
