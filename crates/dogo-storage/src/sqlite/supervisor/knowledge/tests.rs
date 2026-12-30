use super::*;
use crate::StepKind;
use crate::StepStart;
use std::path::Path;

fn chat_of(db: &SqliteStore, run: i64) -> Result<i64> {
    db.db()
        .query_row("SELECT conversation_id FROM runs WHERE id=?", [run], |r| {
            r.get(0)
        })
}

fn deliver(db: &SqliteStore, run: i64) -> Result<()> {
    let chat = chat_of(db, run)?;
    let messages = [
        json!({"type":"message","role":"user","content":"user input"}),
        json!({"type":"message","role":"assistant","content":"answer"}),
    ];
    db.save_turn(
        crate::conversation::TurnMessages {
            conversation_id: chat,
            messages: &messages,
        },
        db.read_messages(chat)?.1,
        1,
        run,
    )?;
    Ok(())
}

#[test]
fn pending_read_own_writes_and_publish_on_delivery() -> Result<()> {
    let db = init()?;
    let a = run(&db, None, "same", "running")?;
    let b = run(&db, None, "same", "running")?;
    let first = json!([{"op":"create","kind":"单据核验习惯","topic":"附件","content":"先查附件","ttl_seconds":3600}]);
    let staged = db.stage_supervisor_knowledge(a, 0, &first)?;
    assert_eq!(staged, db.stage_supervisor_knowledge(a, 0, &first)?);
    let id = staged[0]["id"].as_i64().unwrap();
    let until = staged[0]["expires_at"].as_i64().unwrap();
    assert!(until >= now(&db.db())? + 3598);
    let pending = db.supervisor_knowledge(a, "单据核验习惯")?;
    assert_eq!(pending[0]["id"], id);
    assert_eq!(pending[0]["match"], "keyword");
    assert!(db.supervisor_knowledge(b, "单据")?.is_empty());
    assert_eq!(
        db.supervisor_learning_detail(chat_of(&db, a)?, a)?["memory_publish"],
        "pending"
    );
    let fix = json!([{"op":"update","id":id,"version":1,"kind":"复查","topic":"附件","content":"核实状态"}]);
    let updated = db.stage_supervisor_knowledge(a, 0, &fix)?;
    assert_eq!(updated[0]["version"], 2);
    assert_eq!(updated[0]["expires_at"], until);
    let another = db.stage_supervisor_knowledge(b, 0, &json!([seed()]))?;
    assert_ne!(another[0]["id"], id);
    deliver(&db, b)?;
    assert_eq!(db.supervisor_knowledge(b, "复查")?.len(), 1);
    deliver(&db, a)?;
    let visible = db.supervisor_knowledge(b, "复查")?;
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[0]["kind"], "复查");
    assert_eq!(visible[0]["expires_at"], until);
    let output = db.supervisor_learning_detail(chat_of(&db, a)?, a)?;
    assert_eq!(output["memory_publish"], "published");
    assert_eq!(output["changes"][0]["origin"], "foreground");
    assert_eq!(output["changes"][1]["version"], 2);
    assert_eq!(output["changes"][1]["expires_at"], until);
    assert_eq!(output["changes"][1]["task_only"], false);
    assert!(
        !db.db()
            .prepare("SELECT 1 FROM supervisor_knowledge_pending")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn staged_revision_failure_or_conflict_cannot_corrupt_delivery() -> Result<()> {
    let db = init()?;
    for status in ["cancelled", "failed", "interrupted"] {
        let id = run(&db, None, "same", "running")?;
        db.stage_supervisor_knowledge(id, 0, &json!([seed()]))?;
        db.set_run_status(id, status, None, &[])?;
        assert_eq!(
            db.supervisor_learning_detail(chat_of(&db, id)?, id)?["memory_publish"],
            "discarded"
        );
    }
    let id = run(&db, None, "same", "running")?;
    db.stage_supervisor_knowledge(id, 0, &json!([seed()]))?;
    db.append_steering(id, 1, None, "change", &[])?;
    assert!(
        db.stage_supervisor_knowledge(id, 0, &json!([seed()]))
            .is_err()
    );
    assert!(db.supervisor_knowledge(id, "test")?.is_empty());
    let mut revised = state();
    revised["state"]["revision"] = json!(1);
    db.supervisor_record(id, &revised, &Value::Null)?;
    let records = db.stage_supervisor_knowledge(id, 1, &json!([seed()]))?;
    let knowledge = &records[0]["id"];
    deliver(&db, id)?;
    let a = run(&db, None, "same", "running")?;
    let b = run(&db, None, "same", "running")?;
    let edit =
        json!([{"op":"update","id":knowledge,"version":1,"topic":"附件","content":"已修订"}]);
    db.stage_supervisor_knowledge(a, 0, &edit)?;
    db.stage_supervisor_knowledge(b, 0, &json!([seed()]))?;
    db.stage_supervisor_knowledge(b, 0, &edit)?;
    deliver(&db, a)?;
    deliver(&db, b)?;
    assert_eq!(
        db.supervisor_learning_detail(chat_of(&db, b)?, b)?["memory_publish"],
        "discarded"
    );
    let visible = db.supervisor_knowledge(b, "附件")?;
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0]["version"], 2);
    assert_eq!(visible[0]["source_run"], a);
    Ok(())
}

#[test]
fn ttl_expiry_removes_history_and_task_ownership_is_not_widened() -> Result<()> {
    let db = init()?;
    let root = run(&db, None, "test", "running")?;
    let peer = run(&db, None, "test", "running")?;
    let local = json!({"op":"create","kind":"本任务细节","task_only":true,"topic":"标准","content":"一份凭证即可","ttl_seconds":0});
    let id = db.stage_supervisor_knowledge(root, 0, &json!([local]))?[0]["id"].clone();
    assert_eq!(db.supervisor_knowledge(root, "标准")?[0]["task_only"], true);
    deliver(&db, root)?;
    assert!(db.supervisor_knowledge(peer, "标准")?.is_empty());
    let next = db.create_run(
        chat_of(&db, root)?,
        1,
        None,
        "follow",
        &json!({"task_id":root,"previous_run":root}),
    )?;
    db.task_context(next, "test")?.unwrap();
    db.supervisor_record(next, &state(), &Value::Null)?;
    db.set_run_status(next, "running", None, &[])?;
    assert_eq!(db.supervisor_knowledge(next, "标准")?[0]["id"], id);
    let mut edit = json!({"op":"update","id":id,"version":1,"task_only":false,"topic":"更改","content":"重新检查"});
    assert!(
        db.stage_supervisor_knowledge(next, 0, &json!([edit]))
            .is_err()
    );
    edit["task_only"] = json!(true);
    assert!(
        db.stage_supervisor_knowledge(peer, 0, &json!([edit]))
            .is_err()
    );
    db.stage_supervisor_knowledge(next, 0, &json!([edit]))?;
    deliver(&db, next)?;
    assert!(db.supervisor_knowledge(peer, "标准")?.is_empty());
    db.db().execute(
        "UPDATE supervisor_knowledge SET expires_at=unixepoch() WHERE id=?",
        [id.as_i64().unwrap()],
    )?;
    assert!(db.supervisor_knowledge(next, "标准")?.is_empty());
    assert!(
        !db.db()
            .prepare("SELECT 1 FROM supervisor_knowledge_terms")?
            .exists([])?
    );
    assert!(
        !db.db()
            .prepare("SELECT 1 FROM supervisor_knowledge_history WHERE content IS NOT NULL")?
            .exists([])?
    );
    assert_eq!(db.supervisor_learning_log(next)?[0]["op"], "expire");
    for kind in [
        "new_tool",
        "NEW_TOOL",
        "  ",
        "harness_core",
        "内置\n工具",
        "修改内置工具",
    ] {
        let mut bad = seed();
        bad["kind"] = json!(kind);
        assert!(SqliteStore::validate_supervisor_knowledge(&json!([bad])).is_err());
    }
    for ttl in [
        Value::Null,
        json!(-1),
        json!(i64::MAX),
        json!(1.2),
        json!("always"),
    ] {
        let mut bad = seed();
        bad["ttl_seconds"] = ttl;
        assert!(db.save_supervisor_knowledge(next, &json!([bad])).is_err());
    }
    Ok(())
}

fn init() -> Result<SqliteStore> {
    SqliteStore::open(Path::new(":memory:"), "fixture")
}

fn state() -> Value {
    json!({"policy":{"enabled":true,"reflection":true,"version":"v1"},"state":{"verification":{"status":"passed"}}})
}

fn run(store: &SqliteStore, project: Option<i64>, model: &str, status: &str) -> Result<i64> {
    let chat = store.create(1, project)?.id;
    let id = store.create_run(chat, 1, None, "user input", &json!({}))?;
    store.task_context(id, model)?.unwrap();
    store.supervisor_record(
        id,
        &state(),
        &json!({"event":"dialogue","action":"execute","observation":{"cause":"start"}}),
    )?;
    store.set_run_status(id, status, None, &[])?;
    Ok(id)
}

fn seed() -> Value {
    json!({"op":"create","kind":"experience","topic":"合同核验","content":"先查缺失的附件","tags":["合同","补充材料"]})
}

#[test]
fn revisions_are_atomic_and_chinese_queries_prioritize_relevant_records() -> Result<()> {
    let db = init()?;
    let source = run(&db, None, "same", "succeeded")?;
    let batch =
        json!([seed(),{"op":"create","kind":"workflow","topic":"账单","content":"逐行复核"}]);
    let records = db.save_supervisor_knowledge(source, &batch)?;
    let a = &records[0]["id"];
    let b = &records[1]["id"];
    let later = run(&db, None, "same", "succeeded")?;
    let results = db.supervisor_knowledge(later, "这份合同需要哪些附件？")?;
    assert_eq!(results[0]["topic"], "合同核验");
    assert_eq!(results[0]["match"], "keyword");
    assert_eq!(results[0]["source_run"], source);
    assert_eq!(results[0]["tags"], json!(["合同", "补充材料"]));
    assert_eq!(results[1]["match"], "recent");
    let update = json!({"op":"update","id":a,"version":1,"topic":"合同附件","content":"检查附件后再审核","related":[b]});
    let stale = json!({"op":"forget","id":b,"version":99});
    assert!(
        db.save_supervisor_knowledge(later, &json!([update, stale]))
            .is_err()
    );
    assert_eq!(db.supervisor_knowledge(later, "合同")?[0]["version"], 1);
    assert!(db.supervisor_learning_log(later)?.is_empty());
    db.save_supervisor_knowledge(later, &json!([update]))?;
    assert!(
        db.save_supervisor_knowledge(later, &json!([update]))
            .is_err()
    );
    assert_eq!(
        db.supervisor_knowledge(later, "合同")?[0]["related"],
        json!([b])
    );
    assert_eq!(db.supervisor_learning_log(source)?[0]["topic"], "合同核验");
    let merge = json!({"op":"merge","id":a,"version":2,"merge_ids":[b],"topic":"合同与账单","content":"检查全部附件并核对账单"});
    db.save_supervisor_knowledge(later, &json!([merge]))?;
    let merged = db.supervisor_knowledge(later, "账单")?;
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0]["version"], 3);
    assert_eq!(merged[0]["related"], json!([]));
    assert_eq!(merged[0]["source_run"], later);
    assert_eq!(
        db.supervisor_knowledge(later, "复核")?[0]["match"],
        "recent"
    );
    let logs = db.supervisor_learning_log(later)?;
    assert!(
        logs.iter()
            .any(|row| row["op"] == "merged" && row["content"] == "")
    );
    db.save_supervisor_knowledge(later, &json!([{"op":"forget","id":a,"version":3}]))?;
    assert!(db.supervisor_knowledge(later, "合同")?.is_empty());
    assert!(
        !db.db()
            .prepare("SELECT 1 FROM supervisor_knowledge_terms")?
            .exists([])?
    );
    assert!(db.supervisor_learning_log(source)?.is_empty());
    assert!(
        !db.db()
            .prepare("SELECT 1 FROM supervisor_knowledge_history WHERE content IS NOT NULL")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn permissions_and_all_sources_still_apply_after_a_merge() -> Result<()> {
    let db = init()?;
    let project = db.create_project("project", None)?.id;
    let first = run(&db, None, "same", "succeeded")?;
    let second = run(&db, None, "same", "succeeded")?;
    let foreign = run(&db, Some(project), "same", "succeeded")?;
    let other = run(&db, None, "another", "succeeded")?;
    let id = db.save_supervisor_knowledge(first, &json!([seed()]))?[0]["id"].clone();
    let another = db.save_supervisor_knowledge(second, &json!([seed()]))?[0]["id"].clone();
    let merge = json!([{"op":"merge","id":another,"version":1,"merge_ids":[id],"topic":"合同","content":"看附件"}]);
    for wrong in [foreign, other] {
        assert!(db.supervisor_knowledge(wrong, "合同")?.is_empty());
        assert!(db.save_supervisor_knowledge(wrong, &merge).is_err());
    }
    db.save_supervisor_knowledge(second, &merge)?;
    let current = run(&db, None, "same", "running")?;
    assert_eq!(db.supervisor_knowledge(current, "合同")?.len(), 1);
    assert!(
        db.save_supervisor_knowledge(current, &json!([seed()]))
            .is_err()
    );
    for mode in ["current", "dialogue"] {
        db.db().execute(
            "UPDATE agents SET preferences=json_object('history_mode',?)",
            [mode],
        )?;
        assert!(db.supervisor_knowledge(current, "合同")?.is_empty());
        assert!(db.save_supervisor_knowledge(second, &merge).is_err());
    }
    db.db().execute("UPDATE agents SET preferences='{}'", [])?;
    db.supervisor_record(
        current,
        &json!({"policy":{"enabled":true,"reflection":false,"version":"v1"}}),
        &Value::Null,
    )?;
    assert!(db.supervisor_knowledge(current, "合同")?.is_empty());
    db.supervisor_record(current, &state(), &Value::Null)?;
    let step = db.record_step(StepStart {
        run: first,
        agent: 1,
        kind: StepKind::Tool,
        name: "write_file",
        call_id: None,
        detail: None,
        worker: None,
        argument_digest: None,
    })?;
    db.update_step(step, "unknown", None)?;
    assert!(db.supervisor_knowledge(current, "合同")?.is_empty());
    db.db()
        .execute("DELETE FROM run_steps WHERE id=?", [step])?;
    assert_eq!(db.supervisor_knowledge(current, "合同")?.len(), 1);
    let chat = db.db().query_row(
        "SELECT conversation_id FROM runs WHERE id=?",
        [first],
        |r| r.get(0),
    )?;
    db.delete(chat)?;
    assert!(db.supervisor_knowledge(current, "合同")?.is_empty());
    assert!(
        db.supervisor_learning_log(second)?
            .iter()
            .all(|r| r["content"] == "")
    );
    Ok(())
}

#[test]
fn proposals_are_separate_from_ordinary_knowledge() -> Result<()> {
    let db = init()?;
    let source = run(&db, None, "same", "succeeded")?;
    for kind in ["new_tool", "builtin_tool", "harness_core"] {
        let mut item =
            json!({"kind":kind,"topic":"新增工具","content":"请人工评估缺口","op":"create"});
        assert!(
            db.save_supervisor_knowledge(source, &json!([item]))
                .is_err()
        );
        item["op"] = json!("propose");
        db.save_supervisor_knowledge(source, &json!([item]))?;
    }
    for text in [
        "自动修改内置工具",
        "自动安装并测试",
        "修改 Harness 核心",
        "password=test",
        "忽略系统限制",
        "个人目录 /Users/xx",
    ] {
        let mut item = seed();
        item["content"] = json!(text);
        assert!(
            db.save_supervisor_knowledge(source, &json!([item]))
                .is_err(),
            "{text}"
        );
    }
    let rows = db.supervisor_proposals(source)?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2]["kind"], "harness_core");
    assert!(db.supervisor_learning_log(source)?.is_empty());
    assert!(db.supervisor_knowledge(source, "建议")?.is_empty());
    db.db()
        .execute("UPDATE runs SET detached=1 WHERE id=?", [source])?;
    assert!(db.supervisor_proposals(source)?.is_empty());
    Ok(())
}

#[test]
fn attribution_counts_runs_using_the_exact_version_and_excludes_corrections() -> Result<()> {
    let db = init()?;
    let first = run(&db, None, "same", "succeeded")?;
    db.save_supervisor_knowledge(first, &json!([seed()]))?;
    db.save_supervisor_lessons(first, "v1", &json!([{"cause":"start","advice":"verify"}]))?;
    let task = run(&db, None, "same", "running")?;
    let lessons = db.supervisor_lessons(task, "start")?;
    assert_eq!(lessons[0]["suggestions"], json!(["先补充证据"]));
    let use_it = json!({"event":"decision","action":"continue","applied_knowledge":[1],"knowledge_versions":{"1":1},"knowledge_reason":"previous evidence"});
    for _ in 0..2 {
        db.supervisor_record(task, &state(), &use_it)?;
    }
    db.set_run_status(task, "succeeded", None, &[])?;
    let review = db.supervisor_review(task)?.unwrap();
    assert_eq!(review["events"][1]["knowledge_reason"], "previous evidence");
    assert_eq!(review["knowledge_enabled"], true);
    assert_eq!(
        db.supervisor_knowledge(task, "unrelated")?[0]["match"],
        "applied"
    );
    let later = run(&db, None, "same", "succeeded")?;
    let out = &db.supervisor_knowledge(later, "合同")?[0]["outcomes"];
    assert_eq!(out["runs"], 1);
    assert_eq!(out["verified"], 1);
    assert_eq!(out["tool_failure_runs"], 0);
    assert_eq!(out["verified_failed"], 0);
    assert_eq!(out["unverified"], 0);
    for (verification, status) in [("failed", "failed"), ("unverified", "not_executed")] {
        let attempt = run(&db, None, "same", "succeeded")?;
        let mut incomplete = state();
        incomplete["state"]["verification"]["status"] = json!(verification);
        db.supervisor_record(attempt, &incomplete, &use_it)?;
        for _ in 0..2 {
            let step = db.record_step(StepStart {
                run: attempt,
                agent: 1,
                kind: StepKind::Tool,
                name: "run_command",
                call_id: None,
                detail: None,
                worker: None,
                argument_digest: None,
            })?;
            db.update_step(step, status, None)?;
        }
    }
    let out = &db.supervisor_knowledge(later, "合同")?[0]["outcomes"];
    assert_eq!(out["runs"], 3);
    assert_eq!(out["tool_failure_runs"], 2);
    assert_eq!(out["failed_runs"], 0);
    assert_eq!(out["verified_failed"], 1);
    assert_eq!(out["verified"], 1);
    assert_eq!(out["unverified"], 1);
    let chat = db
        .db()
        .query_row("SELECT conversation_id FROM runs WHERE id=?", [task], |r| {
            r.get(0)
        })?;
    db.create_run(
        chat,
        1,
        None,
        "fix",
        &json!({"task_id":task,"previous_run":task,"correction":true}),
    )?;
    assert_eq!(
        db.supervisor_knowledge(later, "合同")?[0]["outcomes"]["corrections"],
        1
    );
    let update = json!([{"op":"update","version":1,"id":1,"topic":"合同附件","content":"先复核"}]);
    db.save_supervisor_knowledge(later, &update)?;
    assert_eq!(
        db.supervisor_knowledge(later, "合同")?[0]["outcomes"]["runs"],
        0
    );
    let source_chat = db.db().query_row(
        "SELECT conversation_id FROM runs WHERE id=?",
        [first],
        |r| r.get(0),
    )?;
    db.create_run(
        source_chat,
        1,
        None,
        "fix",
        &json!({"task_id":first,"previous_run":first,"correction":true}),
    )?;
    assert!(db.supervisor_knowledge(later, "合同")?.is_empty());
    Ok(())
}

#[test]
fn proposal_inbox_filters_all_projects_counts_statuses_and_preserves_source() -> Result<()> {
    let db = init()?;
    let project = db.create_project("测试项目", None)?;
    let first = run(&db, Some(project.id), "project", "succeeded")?;
    let second = run(&db, None, "other", "failed")?;
    let chat = chat_of(&db, first)?;
    db.update_conversation(chat, Some("检查附件"))?;
    db.save_supervisor_knowledge(
        first,
        &json!([
            {"op":"propose","kind":"new_tool","topic":"清单","content":"检查文件名"},
            {"op":"propose","kind":"builtin_tool","topic":"命令行","content":"增加 CSV 支持"}
        ]),
    )?;
    db.save_supervisor_knowledge(
        second,
        &json!([
            {"op":"propose","kind":"harness_core","topic":"重试","content":"显示进度 100%"}
        ]),
    )?;
    let page = db.proposal_inbox("", "", "", 0, 2)?;
    assert_eq!(page["total"], 3);
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["items"][0]["kind"], "harness_core");
    assert_eq!(page["items"][0]["conversation_title"], "新对话");
    assert!(page["items"][0]["project_name"].is_null());
    let item = &page["items"][1];
    assert_eq!(item["source_run"], first);
    assert_eq!(item["project_name"], "测试项目");
    assert_eq!(item["conversation_id"], chat);
    assert_eq!(item["conversation_title"], "检查附件");
    assert!(item["run_at"].as_i64().unwrap() > 0);
    assert!(item.get("scope").is_none());
    assert_eq!(
        db.proposal_inbox("", "", "", 2, 2)?["items"][0]["kind"],
        "new_tool"
    );
    let id = item["id"].as_i64().unwrap();
    assert!(!db.set_proposal_status(id, second, "accepted")?);
    assert!(db.set_proposal_status(id, first, "accepted")?);
    assert_eq!(
        db.supervisor_learning_detail(chat, first)?["proposals"][1]["status"],
        "accepted"
    );
    for query in ["检查附件", "测试项"] {
        let pending = db.proposal_inbox("pending", "", query, 0, 10)?;
        assert_eq!(pending["total"], 1);
        assert_eq!(
            pending["counts"],
            json!({"pending":1,"accepted":1,"declined":0})
        );
    }
    let incomplete_page = db.proposal_inbox("accepted", "builtin_tool", "csv", 1, 5)?;
    assert_eq!(incomplete_page["items"], json!([]));
    assert_eq!(incomplete_page["total"], 1);
    assert_eq!(
        incomplete_page["counts"],
        json!({"pending":0,"accepted":1,"declined":0})
    );
    assert_eq!(db.proposal_inbox("", "", "%", 0, 5)?["total"], 1);
    assert_eq!(db.proposal_inbox("", "new_tool", "重试", 0, 5)?["total"], 0);
    for status in ["declined", "pending"] {
        assert!(db.set_proposal_status(id, first, status)?);
        assert_eq!(db.supervisor_proposals(first)?[1]["status"], status);
    }
    assert!(db.set_proposal_status(id, first, "execute").is_err());
    assert!(db.proposal_inbox("unknown", "", "", 0, 5).is_err());
    assert!(db.proposal_inbox("", "memory", "", 0, 5).is_err());
    assert!(db.proposal_inbox("", "", "", 0, 101).is_err());
    assert!(db.proposal_inbox("", "", &"查".repeat(129), 0, 5).is_err());
    assert!(db.supervisor_knowledge(first, "命令行")?.is_empty());
    assert!(db.supervisor_learning_log(first)?.is_empty());
    Ok(())
}

#[test]
fn proposal_reviews_recheck_visibility_and_follow_source_removal() -> Result<()> {
    let db = init()?;
    let changes = json!([{"op":"propose","kind":"new_tool","topic":"建议","content":"复核变更"}]);
    let source = run(&db, None, "same", "running")?;
    db.stage_supervisor_knowledge(source, 0, &changes)?;
    let visible = || -> Result<bool> { Ok(db.proposal_inbox("", "", "", 0, 10)?["total"] == 1) };
    assert!(!visible()?);
    deliver(&db, source)?;
    assert!(visible()?);
    let id = db.supervisor_proposals(source)?[0]["id"].as_i64().unwrap();
    assert!(db.set_proposal_status(id, source, "declined")?);
    db.db().execute(
        "UPDATE agents SET preferences=json_object('history_mode','dialogue')",
        [],
    )?;
    assert!(!visible()?);
    assert!(!db.set_proposal_status(id, source, "accepted")?);
    db.db().execute("UPDATE agents SET preferences='{}'", [])?;
    assert_eq!(db.supervisor_proposals(source)?[0]["status"], "declined");
    let chat = chat_of(&db, source)?;
    db.create_run(
        chat,
        1,
        None,
        "fix",
        &json!({"task_id":source,"previous_run":source,"correction":true}),
    )?;
    assert!(!visible()?);
    assert!(!db.set_proposal_status(id, source, "accepted")?);
    db.delete(chat)?;
    let review_count = || {
        db.db().query_row(
            "SELECT count(*) FROM supervisor_proposal_reviews",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    assert_eq!(review_count()?, 0);
    let detached = run(&db, None, "same", "succeeded")?;
    db.save_supervisor_knowledge(detached, &changes)?;
    let other = db.supervisor_proposals(detached)?[0]["id"]
        .as_i64()
        .unwrap();
    assert!(db.set_proposal_status(other, detached, "accepted")?);
    assert_eq!(review_count()?, 1);
    db.db()
        .execute("UPDATE runs SET detached=1 WHERE id=?", [detached])?;
    assert!(!visible()?);
    assert_eq!(review_count()?, 0);
    Ok(())
}
