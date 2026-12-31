use super::*;
use crate::conversation::TurnMessages;
use std::path::Path;

fn start(store: &SqliteStore, chat: i64, request: &Value, scope: &str) -> Result<i64> {
    let run = store.create_run(chat, 1, None, "run", request)?;
    store.task_context(run, scope)?.unwrap();
    store.set_run_status(run, "running", None, &[])?;
    store.supervisor_record(
        run,
        &json!({"policy":{"enabled":true},"state":{}}),
        &Value::Null,
    )?;
    Ok(run)
}

fn fixture() -> Result<(SqliteStore, i64, i64)> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let chat = store.create(1, None)?.id;
    let run = start(&store, chat, &json!({}), "scope")?;
    Ok((store, chat, run))
}

fn answer() -> Value {
    json!({"answer":"可以先赶进度","reason":"只是讨论"})
}

fn deliver(store: &SqliteStore, chat: i64, run: i64) -> Result<()> {
    let (_, checkpoint) = store.read_messages(chat)?;
    let messages = [
        json!({"role":"user","content":"run"}),
        json!({"role":"assistant","content":"done"}),
    ];
    store.save_turn(
        TurnMessages {
            conversation_id: chat,
            messages: &messages,
        },
        checkpoint,
        1,
        run,
    )?;
    Ok(())
}

#[test]
fn fifo_discussion_and_atomic_intervention() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let a = s.enqueue_discussion(run, Some("k"), "建议？")?;
    let b = s.enqueue_discussion(run, Some("k2"), "就这么办")?;
    assert!(a > 0 && b > a);
    assert_eq!(
        s.discussion_request(chat, run, "k")?.as_deref(),
        Some("建议？")
    );
    assert!(s.discussion_request(chat + 1, run, "k")?.is_none());
    assert!(s.discussion_request(chat, run + 1, "k")?.is_none());
    assert!(deliver(&s, chat, run).is_err());
    assert!(!s.complete_discussion(run, b, &answer(), None)?);
    let mut decision = answer();
    decision["board"] = json!({"任意标题":[{"讨论":a,"priority":3}]});
    assert!(s.complete_discussion(run, a, &decision, None)?);
    assert!(!s.complete_discussion(run, a, &decision, None)?);
    assert!(s.steering(run)?.is_empty());
    assert_eq!(s.discussion_board(run)?, decision["board"]);
    assert_eq!(s.discussions(run)?[1]["status"], "pending");

    let mut change =
        json!({"answer":"我会转达","reason":"已经确定","instruction":"保持兼容","board":42});
    assert!(s.complete_discussion(run, b, &change, Some(1)).is_err());
    assert!(s.steering(run)?.is_empty());
    assert_eq!(s.discussions(run)?[1]["status"], "pending");
    change["board"] = json!({"新方案":{"关联":b}});
    assert!(!s.complete_discussion(run, b, &change, Some(2))?);
    assert!(s.complete_discussion(run, b, &change, Some(1))?);
    assert!(!s.complete_discussion(run, b, &change, Some(2))?);
    assert_eq!(s.steering(run)?, vec![("保持兼容".to_string(), vec![])]);
    assert_eq!(s.discussion_board(run)?, change["board"]);
    let rows = s.discussions(run)?;
    assert_eq!(
        rows[1],
        json!({"id":b,"message":"就这么办","status":"answered","answer":"我会转达","reason":"已经确定","instruction":"保持兼容","ordinal":1})
    );
    let progress = json!({"turns":[{"id":run,"status":"running"}],"last_failure":{"id":run}});
    let managed = s.add_progress(chat, progress.clone(), true)?;
    assert_eq!(managed["turns"][0]["discussions"], json!(rows));
    assert_eq!(managed["last_failure"]["discussions"], json!(rows));
    assert!(!managed.to_string().contains("新方案"));
    assert_eq!(s.add_progress(chat, progress.clone(), false)?, progress);
    assert!(s.add_progress(chat + 1, progress, true)?["turns"][0]["discussions"].is_null());
    deliver(&s, chat, run)?;
    assert_eq!(s.enqueue_discussion(run, None, "late")?, 0);
    assert_eq!(s.discussions(run)?, rows);
    assert!(s.set_discussion_board(run, &json!({})).is_err());
    s.delete(chat)?;
    assert!(s.discussions(run)?.is_empty());
    for name in ["supervisor_boards", "run_discussions", "run_steering"] {
        assert!(
            !s.db()
                .prepare(&format!("SELECT 1 FROM {name}"))?
                .exists([])?
        );
    }
    Ok(())
}

#[test]
fn task_inherits_board_but_following_chat_only_sees_recent_public_pairs() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let board = json!({"小组甲":{"备忘":"任务内使用"}});
    s.set_discussion_board(run, &board)?;
    for i in 1..=8 {
        let id = s.enqueue_discussion(run, None, &format!("q{i}"))?;
        let mut reply = answer();
        if i == 8 {
            reply["failed"] = json!(true);
        }
        assert!(s.complete_discussion(run, id, &reply, None)?);
    }
    deliver(&s, chat, run)?;
    let next = start(
        &s,
        chat,
        &json!({"task_id":run,"previous_run":run}),
        "scope",
    )?;
    let public = s.recent_discussion_dialogue(next)?;
    assert_eq!(public.len(), 6);
    assert_eq!(public[0], json!({"message":"q2","answer":"可以先赶进度"}));
    assert_eq!(public[5]["message"], "q7");
    assert_eq!(s.discussion_board(next)?, board);
    s.set_discussion_board(next, &json!({}))?;
    assert_eq!(s.discussion_board(next)?, json!({}));
    assert_eq!(s.discussion_board(run)?, board);
    s.set_run_status(next, "succeeded", None, &[])?;
    let other = start(&s, chat, &json!({}), "scope")?;
    assert_eq!(s.discussion_board(other)?, json!({}));
    assert_eq!(s.recent_discussion_dialogue(other)?, public);
    let another = start(&s, s.create(1, None)?.id, &json!({}), "scope")?;
    assert!(s.recent_discussion_dialogue(another)?.is_empty());
    let foreign = start(&s, chat, &json!({}), "other")?;
    assert!(s.recent_discussion_dialogue(foreign)?.is_empty());
    s.db()
        .execute_batch("UPDATE agents SET preferences='{\"history_mode\":\"current\"}'")?;
    assert!(s.recent_discussion_dialogue(other)?.is_empty());
    s.db().execute_batch("UPDATE agents SET preferences='{}'")?;
    s.db()
        .execute("UPDATE runs SET detached=1 WHERE id=?", [run])?;
    assert!(s.recent_discussion_dialogue(other)?.is_empty());
    assert!(s.discussions(run)?.is_empty());
    Ok(())
}

#[test]
fn paused_agents_leave_room_for_follow_up_control() -> Result<()> {
    let (s, _, run) = fixture()?;
    let spec = json!({"message":"independent read"});
    for _ in 0..8 {
        let id = s.enqueue_discussion(run, None, "check")?;
        let agent = s.start_discussion_agent(run, id, &spec)?;
        assert!(agent > 0);
        assert!(s.update_discussion_agent(run, agent, "paused", &json!({}))?);
    }
    let follow_up = s.enqueue_discussion(run, None, "resume")?;
    assert!(follow_up > 0);
    assert_eq!(s.start_discussion_agent(run, follow_up, &spec)?, 0);
    assert!(s.complete_discussion(run, follow_up, &answer(), None)?);
    Ok(())
}

#[test]
fn bounded_inbox_rejects_late_writes_and_survives_pause() -> Result<()> {
    let (s, chat, run) = fixture()?;
    assert_eq!(s.enqueue_discussion(run, None, &"a".repeat(16385))?, 0);
    assert_eq!(s.enqueue_discussion(run, None, " ")?, 0);
    assert!(
        s.set_discussion_board(run, &json!({"key":"x".repeat(16384)}))
            .is_err()
    );
    let mut ids = vec![];
    for _ in 0..8 {
        ids.push(s.enqueue_discussion(run, None, "ok")?);
    }
    assert_eq!(s.enqueue_discussion(run, None, "too many pending")?, 0);
    s.pause(chat, run)?;
    assert!(!s.complete_discussion(run, ids[0], &answer(), None)?);
    assert_eq!(s.enqueue_discussion(run, None, "paused")?, 0);
    s.db()
        .execute("UPDATE runs SET pause_requested=0 WHERE id=?", [run])?;
    for id in ids {
        assert!(s.complete_discussion(run, id, &answer(), None)?);
    }
    for _ in 8..64 {
        let id = s.enqueue_discussion(run, None, "ok")?;
        assert!(s.complete_discussion(run, id, &answer(), None)?);
    }
    assert_eq!(s.enqueue_discussion(run, None, "too many messages")?, 0);
    let run = start(&s, chat, &json!({}), "scope")?;
    for _ in 0..4 {
        assert!(s.enqueue_discussion(run, None, &"a".repeat(16384))? > 0);
    }
    assert_eq!(s.enqueue_discussion(run, None, "too many bytes")?, 0);
    s.set_run_status(run, "cancelled", None, &[])?;
    assert_eq!(s.discussions(run)?.len(), 4);
    assert_eq!(s.enqueue_discussion(run, None, "no")?, 0);
    Ok(())
}

#[test]
fn interrupted_discussion_retains_supersession_and_revisit_across_restore() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let before = s.enqueue_discussion(run, Some("first"), "先讨论旧方案")?;
    s.append_steering(run, 1, None, "改为只读", &[])?;
    let after = s.enqueue_discussion(run, Some("last"), "何时检查？")?;
    s.interrupt_abandoned_runs(&[])?;
    assert!(s.requeue(chat, run, None)?);
    s.set_run_status(run, "running", None, &[])?;
    let rows = s.discussions(run)?;
    assert_eq!(rows[0]["superseded"], true);
    assert!(rows[1]["superseded"].is_null());
    assert!(!s.complete_discussion(run, before, &answer(), None)?);
    let mut decision = answer();
    decision["failed"] = json!(true);
    assert!(s.complete_discussion(run, before, &decision, None)?);
    let mut decision = answer();
    for (revisit, deadline) in [(0, 5), (1025, 5), (1, -1)] {
        decision["revisit_after"] = json!(revisit);
        decision["deadline_batch"] = json!(deadline);
        assert!(s.complete_discussion(run, after, &decision, None).is_err());
    }
    decision["revisit_after"] = json!(3);
    decision["deadline_batch"] = json!(7);
    assert!(s.complete_discussion(run, after, &decision, None)?);
    assert_eq!(s.discussions(run)?[1]["revisit_after"], 3);
    assert_eq!(s.discussions(run)?[1]["deadline_batch"], 7);
    assert_eq!(s.steering(run)?, vec![("改为只读".to_owned(), vec![])]);
    Ok(())
}

#[test]
fn reviewing_discussion_labels_controller_instructions_and_honors_history_preferences() -> Result<()>
{
    let (s, chat, run) = fixture()?;
    let policy = json!({"policy":{"enabled":true,"reflection":true,"version":"v12"},"state":{}});
    s.supervisor_record(run, &policy, &Value::Null)?;
    let id = s.enqueue_discussion(run, None, "公开问题")?;
    let worker = s.start_discussion_agent(
        run,
        id,
        &json!({"message":"核对资料","reason":"需要证据","private":"private spec"}),
    )?;
    assert!(s.update_discussion_agent(
        run,
        worker,
        "completed",
        &json!({"report":"支线结论","raw":"private record"})
    )?);
    let decision = json!({"answer":"公开答案","instruction":"约束调整","reason":"介入原因","board":{"私有列":[1]}});
    assert!(s.complete_discussion(run, id, &decision, Some(1))?);
    let id = s.enqueue_discussion(run, None, "token=sample-private")?;
    assert!(s.complete_discussion(run, id, &answer(), None)?);
    deliver(&s, chat, run)?;
    let pages = s.supervisor_review_pages(run)?;
    let data = json!(pages).to_string();
    for marker in [
        "公开问题",
        "公开答案",
        "约束调整",
        "介入原因",
        "支线结论",
        "已省略敏感",
        "discussion_id",
    ] {
        assert!(data.contains(marker), "{marker} missing from {data}");
    }
    assert!(!data.contains("私有列") && !data.contains("sample-private"));
    assert!(!data.contains("private record") && !data.contains("private spec"));
    assert_eq!(s.supervisor_review(run)?.unwrap()["supplements"], json!([]));
    let next = start(
        &s,
        chat,
        &json!({"task_id":run,"previous_run":run}),
        "scope",
    )?;
    s.supervisor_record(next, &policy, &Value::Null)?;
    s.set_run_status(next, "succeeded", None, &[])?;
    for (mode, visible) in [
        (crate::agent::HistoryMode::Dialogue, true),
        (crate::agent::HistoryMode::Current, false),
    ] {
        s.db().execute(
            "UPDATE agents SET preferences=?",
            [json!({"history_mode":mode})],
        )?;
        assert_eq!(
            s.recent_discussion_dialogue(next)?.len(),
            if visible { 2 } else { 0 }
        );
        assert_eq!(s.discussion_board(next)?, json!({}));
        let data = json!(s.supervisor_review_pages(next)?).to_string();
        assert_eq!(data.contains("公开问题"), visible);
        assert!(!data.contains("支线结论") && !data.contains("核对资料"));
        assert!(
            !data.contains("约束调整") && !data.contains("介入原因") && !data.contains("私有列")
        );
    }
    Ok(())
}

#[test]
fn paused_dialogue_follows_only_the_selected_task_and_stays_separate_from_its_goal() -> Result<()> {
    let (store, chat, old) = fixture()?;
    let id = store.enqueue_discussion(old, None, "question")?;
    assert!(store.complete_discussion(
        old,
        id,
        &json!({"answer":"answer","instruction":"check before writing","reason":"private"}),
        Some(1)
    )?);
    store.set_run_status(old, "paused", None, &[])?;
    let next = start(&store, chat, &json!({}), "scope")?;
    assert!(store.recent_discussion_dialogue(next)?.is_empty());
    assert!(store.previous_adjustments(next)?.is_empty());
    let joined = store
        .continue_task(next, old, "scope", |_| "scope".to_owned())?
        .unwrap();
    assert_eq!(joined.context.goal, "run\nrun");
    assert_eq!(
        store.recent_discussion_dialogue(next)?,
        vec![json!({"message":"question","answer":"answer"})]
    );
    assert_eq!(
        store.previous_adjustments(next)?,
        vec![json!({"round":1,"discussion_id":id,"instruction":"check before writing"})]
    );
    Ok(())
}

#[test]
fn prior_interventions_do_not_become_user_authored_goals() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let id = s.enqueue_discussion(run, None, "private discussion")?;
    assert!(s.complete_discussion(
        run,
        id,
        &json!({"answer":"done","reason":"ok","instruction":"scheduler constraint"}),
        Some(1)
    )?);
    s.append_steering(run, 2, None, "direct user text", &[])?;
    deliver(&s, chat, run)?;
    let next = start(
        &s,
        chat,
        &json!({"task_id":run,"previous_run":run}),
        "scope",
    )?;
    assert_eq!(
        s.task_context(next, "scope")?.unwrap().goal,
        "run\ndirect user text\nrun"
    );
    assert_eq!(
        s.previous_adjustments(next)?,
        vec![json!({"round":1,"discussion_id":id,"instruction":"scheduler constraint"})]
    );
    assert!(s.previous_adjustments(run)?.is_empty());
    Ok(())
}

#[test]
fn independent_agents_keep_active_work_and_published_answers_separate() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let other = start(&s, s.create(1, None)?.id, &json!({}), "scope")?;
    let first = s.enqueue_discussion(run, None, "first")?;
    let second = s.enqueue_discussion(run, None, "second")?;
    let third = s.enqueue_discussion(run, None, "third")?;
    let spec = json!({"message":"inspect files","reason":"need evidence","progress":"collecting","credential":"never show"});
    assert_eq!(s.start_discussion_agent(other, first, &spec)?, 0);
    assert_eq!(s.start_discussion_agent(run, second, &spec)?, 0);
    let a = s.start_discussion_agent(run, first, &spec)?;
    let b = s.start_discussion_agent(run, first, &spec)?;
    assert!(s.discussion_agent_running(run, a)?);
    assert!(!s.discussion_agent_running(other, a)?);
    assert!(a > 0 && b > a);
    assert!(!s.update_discussion_agent(other, a, "failed", &json!({}))?);
    assert!(!s.complete_discussion(run, first, &answer(), None)?);
    assert!(!s.complete_discussion(run, third, &answer(), None)?);
    assert!(s.complete_discussion(run, second, &answer(), None)?);
    let c = s.start_discussion_agent(run, third, &spec)?;
    assert!(c > b);
    assert!(s.update_discussion_agent(run, a, "paused", &json!({"progress":"private details"}))?);
    assert!(s.update_discussion_agent(run, b, "completed", &json!({"report":"private result"}))?);
    assert!(!s.update_discussion_agent(run, b, "running", &json!({}))?);
    assert!(!s.complete_discussion(run, first, &answer(), None)?);
    let progress = s.add_progress(chat, json!({"turns":[{"id":run,"status":"running"}]}), true)?;
    assert_eq!(
        progress["turns"][0]["discussions"][0]["agents"][0],
        json!({"id":a,"message":"inspect files","reason":"need evidence","progress":"collecting","status":"paused"})
    );
    assert!(
        !progress.to_string().contains("private") && !progress.to_string().contains("never show")
    );
    assert!(s.steering(run)?.is_empty());
    assert!(!s.discussion_agent_running(run, a)?);
    assert!(!s.discussion_agent_running(run, b)?);
    assert!(s.update_discussion_agent(run, c, "stopped", &json!({}))?);
    assert!(s.complete_discussion(run, third, &answer(), None)?);
    assert!(deliver(&s, chat, run).is_err());
    assert!(s.update_discussion_agent(run, a, "running", &json!({}))?);
    assert!(s.update_discussion_agent(run, a, "completed", &json!({"report":"ok"}))?);
    assert!(s.complete_discussion(run, first, &answer(), None)?);
    assert_eq!(
        s.discussion_agents(run)?[1]["detail"]["report"],
        "private result"
    );
    assert_eq!(s.start_discussion_agent(run, first, &spec)?, 0);
    deliver(&s, chat, run)?;
    assert!(s.steering(run)?.is_empty());
    s.delete(chat)?;
    assert_eq!(
        s.db()
            .query_row("SELECT COUNT(*) FROM discussion_agents", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn discussion_results_publish_only_explicit_terminal_excerpts() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let id = s.enqueue_discussion(run, None, "核查两个版本")?;
    let spec = json!({"message":"比较接口","reason":"要确认兼容性",
        "workspace_kind":"project","workspace_id":"private-project","root":"/private/root"});
    let first = s.start_discussion_agent(run, id, &spec)?;
    let second = s.start_discussion_agent(run, id, &spec)?;
    let detail = json!({
        "public_summary":" 已核查本地版本 ", "public_blocker":"远端不可用",
        "report":"private report","blocker":"private blocker",
        "items":[{"text":"private item"}],"evidence":[{"input":"private evidence"}],
        "raw":"private tool output"
    });
    assert!(s.update_discussion_agent(run, first, "paused", &detail)?);
    assert!(s.discussions(run)?[0]["agents"][0]["public_summary"].is_null());
    assert!(s.update_discussion_agent(run, first, "partial", &detail)?);
    assert!(!s.discussion_agent_running(run, first)?);
    assert!(!s.update_discussion_agent(run, first, "completed", &json!({}))?);
    assert!(!s.complete_discussion(run, id, &answer(), None)?);
    assert!(s.update_discussion_agent(
        run,
        second,
        "blocked",
        &json!({"public_blocker":"无法连接","report":"private detail"})
    )?);
    assert!(!s.update_discussion_agent(run, second, "running", &json!({}))?);
    let public = s.discussions(run)?;
    assert_eq!(
        public[0]["agents"][0],
        json!({"id":first, "message":"比较接口", "reason":"要确认兼容性",
        "workspace_kind":"project","workspace_explicit":true,
        "status":"partial", "public_summary":"已核查本地版本", "public_blocker":"远端不可用"})
    );
    assert_eq!(public[0]["agents"][1]["status"], "blocked");
    assert_eq!(public[0]["agents"][1]["public_blocker"], "无法连接");
    assert!(!json!(public).to_string().contains("private"));
    assert_eq!(s.discussion_agents(run)?[0]["detail"], detail);
    assert!(s.complete_discussion(run, id, &answer(), None)?);
    deliver(&s, chat, run)?;
    assert_eq!(s.discussions(run)?[0]["agents"], public[0]["agents"]);
    Ok(())
}

#[test]
fn public_agent_result_checks_full_text_before_shortening_and_never_serializes_objects()
-> Result<()> {
    let (s, _, run) = fixture()?;
    let id = s.enqueue_discussion(run, None, "review")?;
    let spec = json!({"message":"inspect"});
    let a = s.start_discussion_agent(run, id, &spec)?;
    let b = s.start_discussion_agent(run, id, &spec)?;
    assert!(s.update_discussion_agent(
        run,
        a,
        "partial",
        &json!({
            "public_summary":"好".repeat(501), "public_blocker":"等".repeat(241)
        })
    )?);
    assert!(s.update_discussion_agent(
        run,
        b,
        "blocked",
        &json!({
            "public_summary":format!("{} token=secret", "x".repeat(600)),
            "public_blocker":{"input":"secret"}
        })
    )?);
    let agents = &s.discussions(run)?[0]["agents"];
    assert_eq!(
        agents[0]["public_summary"],
        format!("{}…", "好".repeat(499))
    );
    assert_eq!(
        agents[0]["public_blocker"],
        format!("{}…", "等".repeat(239))
    );
    assert!(agents[1]["public_summary"].is_null() && agents[1]["public_blocker"].is_null());
    Ok(())
}

#[test]
fn v17_keeps_legacy_failed_reports_private_and_preserves_agent_ids() -> Result<()> {
    use crate::sqlite::migrations;
    let (s, chat, run) = fixture()?;
    let discussion = s.enqueue_discussion(run, None, "check")?;
    {
        let mut db = s.db();
        db.execute_batch(
            "DROP TRIGGER discussion_agent_interrupted;
             DROP TRIGGER discussion_agent_superseded;
             DROP TABLE discussion_agents;
             CREATE TABLE discussion_agents(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                run_id INTEGER NOT NULL, discussion_id INTEGER NOT NULL, scope TEXT NOT NULL,
                spec TEXT NOT NULL CHECK(json_type(spec)='object' AND octet_length(spec)<=32768),
                status TEXT NOT NULL CHECK(status IN ('running','paused','completed','failed','stopped','interrupted')),
                detail TEXT NOT NULL DEFAULT '{}' CHECK(json_type(detail)='object' AND octet_length(detail)<=65536),
                created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
                FOREIGN KEY(run_id,discussion_id) REFERENCES run_discussions(run_id,id) ON DELETE CASCADE
             ) STRICT;
             PRAGMA user_version=16;",
        )?;
        workers::install(&db)?;
        for id in [7, 42] {
            db.execute(
                "INSERT INTO discussion_agents VALUES(?1,?2,?3,'scope',?4,'failed',?5,100,200)",
                params![
                    id,
                    run,
                    discussion,
                    json!({"message":"original"}),
                    json!({"report":"private", "blocked":true})
                ],
            )?;
        }
        db.execute_batch("DELETE FROM discussion_agents WHERE id=42; PRAGMA trusted_schema=OFF;")?;
        // 模拟已校验备份的暂存升级，回滚后仍应可按普通启动路径重试。
        let tx = db.transaction()?;
        migrations::upgrade(&tx, 16)?;
        assert_eq!(migrations::version(&tx)?, migrations::VERSION);
        tx.rollback()?;
        assert_eq!(migrations::version(&db)?, 16);
        assert!(
            db.execute("UPDATE discussion_agents SET status='partial'", [])
                .is_err()
        );
        migrations::apply(&mut db, "test")?;
        migrations::apply(&mut db, "test")?;
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(
            db.prepare(
                "SELECT 1 FROM discussion_agents WHERE id=7 AND created_ms=100 AND updated_ms=200"
            )?
            .exists([])?
        );
    }
    let old = &s.discussion_agents(run)?[0];
    assert_eq!(old["status"], "failed");
    assert_eq!(old["detail"], json!({"report":"private","blocked":true}));
    assert_eq!(old["spec"]["message"], "original");
    assert!(!json!(s.discussions(run)?).to_string().contains("private"));
    let spec = json!({"message":"new"});
    for status in ["partial", "blocked"] {
        let id = s.start_discussion_agent(run, discussion, &spec)?;
        assert!(id > 42);
        assert!(s.update_discussion_agent(run, id, status, &json!({}))?);
    }
    let agent = s.start_discussion_agent(run, discussion, &spec)?;
    assert!(s.discussion_agent_running(run, agent)?);
    s.set_run_status(run, "interrupted", None, &[])?;
    assert_eq!(s.discussion_agents(run)?[3]["status"], "interrupted");
    s.delete(chat)?;
    assert_eq!(
        s.db()
            .query_row("SELECT count(*) FROM discussion_agents", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn direct_steering_keeps_assigned_agents_and_their_pending_reports() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let first = s.enqueue_discussion(run, None, "first")?;
    let second = s.enqueue_discussion(run, None, "second")?;
    let ordinary = s.enqueue_discussion(run, None, "ordinary")?;
    let spec = json!({"message":"check","reason":"no changes"});
    let a = s.start_discussion_agent(run, first, &spec)?;
    let b = s.start_discussion_agent(run, first, &spec)?;
    let c = s.start_discussion_agent(run, second, &spec)?;
    assert!(s.update_discussion_agent(run, b, "paused", &json!({}))?);
    assert!(s.update_discussion_agent(run, c, "completed", &json!({"report":"ready"}))?);
    s.append_steering(run, 1, None, "new main direction", &[])?;
    let rows = s.discussions(run)?;
    assert!(rows[0]["superseded"].is_null() && rows[1]["superseded"].is_null());
    assert_eq!(rows[2]["superseded"], true);
    assert_eq!(s.start_discussion_agent(run, ordinary, &spec)?, 0);
    assert!(s.discussion_agent_running(run, a)?);
    let agents = s.discussion_agents(run)?;
    assert_eq!(agents[0]["spec"], spec);
    assert_eq!(agents[1]["status"], "paused");
    assert_eq!(agents[2]["detail"]["report"], "ready");
    assert!(s.complete_discussion(run, second, &answer(), None)?);
    let mut failed = answer();
    failed["failed"] = json!(true);
    assert!(s.complete_discussion(run, ordinary, &failed, None)?);
    assert!(deliver(&s, chat, run).is_err());
    assert!(s.update_discussion_agent(run, b, "running", &json!({}))?);
    for agent in [a, b] {
        assert!(s.update_discussion_agent(run, agent, "completed", &json!({"report":"done"}))?);
    }
    assert!(s.complete_discussion(run, first, &answer(), None)?);
    deliver(&s, chat, run)?;
    assert_eq!(
        s.steering(run)?,
        vec![("new main direction".to_owned(), vec![])]
    );
    Ok(())
}

#[test]
fn scope_pause_and_whole_run_stop_reject_late_agent_writes() -> Result<()> {
    let (s, chat, run) = fixture()?;
    let first = s.enqueue_discussion(run, None, "first")?;
    let spec = json!({"message":"task"});
    let a = s.start_discussion_agent(run, first, &spec)?;
    s.db()
        .execute("UPDATE task_rounds SET scope='other' WHERE run_id=?", [run])?;
    assert!(!s.update_discussion_agent(run, a, "completed", &json!({}))?);
    assert!(s.discussion_agents(run)?.is_empty());
    assert!(!s.discussion_agent_running(run, a)?);
    assert!(s.discussions(run)?[0]["agents"].is_null());
    s.db()
        .execute("UPDATE task_rounds SET scope='scope' WHERE run_id=?", [run])?;
    assert!(s.discussion_agent_running(run, a)?);
    assert!(s.update_discussion_agent(run, a, "completed", &json!({}))?);
    assert!(s.complete_discussion(run, first, &answer(), None)?);
    let second = s.enqueue_discussion(run, None, "second")?;
    let b = s.start_discussion_agent(run, second, &spec)?;
    assert!(s.pause(chat, run)?);
    assert!(!s.update_discussion_agent(run, b, "completed", &json!({}))?);
    s.set_run_status(run, "paused", None, &[])?;
    assert_eq!(s.discussion_agents(run)?[1]["status"], "interrupted");
    assert!(s.requeue(chat, run, None)?);
    s.set_run_status(run, "running", None, &[])?;
    assert!(!s.update_discussion_agent(run, b, "running", &json!({}))?);
    let mut failed = answer();
    failed["failed"] = json!(true);
    assert!(s.complete_discussion(run, second, &failed, None)?);
    let third = s.enqueue_discussion(run, None, "third")?;
    let c = s.start_discussion_agent(run, third, &spec)?;
    s.set_run_status(run, "cancelled", None, &[])?;
    assert_eq!(s.discussion_agents(run)?[2]["status"], "interrupted");
    assert!(!s.update_discussion_agent(run, c, "completed", &json!({}))?);
    Ok(())
}

#[test]
fn agent_admission_is_bounded_and_isolated() -> Result<()> {
    let (s, _, run) = fixture()?;
    let discussion = s.enqueue_discussion(run, None, "test")?;
    for invalid in [
        json!({}),
        json!({"message":"  "}),
        json!({"message":"x","progress":"y".repeat(1025)}),
        json!({"message":"x","too_large":"z".repeat(32768)}),
    ] {
        assert!(s.start_discussion_agent(run, discussion, &invalid).is_err());
    }
    let spec = json!({"message":"one"});
    for _ in 0..4 {
        let mut last = 0;
        for _ in 0..8 {
            last = s.start_discussion_agent(run, discussion, &spec)?;
            assert!(last > 0);
        }
        assert!(s.update_discussion_agent(run, last, "paused", &json!({}))?);
        assert!(
            s.update_discussion_agent(run, last, "invalid", &json!({}))
                .is_err()
        );
        assert!(
            s.update_discussion_agent(run, last, "running", &json!({"oversize":"a".repeat(65536)}))
                .is_err()
        );
        assert_eq!(s.start_discussion_agent(run, discussion, &spec)?, 0);
        assert_eq!(s.interrupt_discussion_agents(run)?, 8);
        assert_eq!(s.interrupt_discussion_agents(run)?, 0);
    }
    assert_eq!(s.discussion_agents(run)?.len(), 32);
    assert_eq!(s.start_discussion_agent(run, discussion, &spec)?, 0);
    Ok(())
}
