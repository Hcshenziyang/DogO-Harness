use super::*;
use std::path::Path;

fn start(store: &SqliteStore, project: Option<i64>, scope: &str) -> Result<i64> {
    let chat = store.create(1, project)?.id;
    let id = store.create_run(chat, 1, None, "sample", &json!({}))?;
    store.task_context(id, scope)?.unwrap();
    store.supervisor_record(id, &state(), &Value::Null)?;
    store.set_run_status(id, "succeeded", None, &[])?;
    Ok(id)
}

fn state() -> Value {
    json!({"policy":{"enabled":true,"reflection":true,"version":"active"},"state":{"revision":0}})
}

fn seed() -> Value {
    json!({"op":"create","kind":"写作","topic":"先给结论","content":"先写结论再列证据","tags":["写作建议"]})
}

fn list(store: &SqliteStore) -> Result<Value> {
    store.experience_library(1, "all", "", "", "recent", 0)
}

#[test]
fn counts_actual_same_scope_events_once_per_run_and_version() -> Result<()> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let run = start(&store, None, "a")?;
    let record = store.save_supervisor_knowledge(run, &json!([seed()]))?;
    let id = record[0]["id"].as_i64().unwrap();
    let event = json!({"recalled_knowledge":[id],"applied_knowledge":[id],"knowledge_versions":{id.to_string():1}});
    let use_run = start(&store, None, "a")?;
    store.supervisor_record(use_run, &state(), &event)?;
    store.supervisor_record(use_run, &state(), &event)?;
    let other = start(&store, None, "b")?;
    store.supervisor_record(other, &state(), &event)?;
    let recall = start(&store, None, "a")?;
    store.supervisor_record(
        recall,
        &state(),
        &json!({"recalled_knowledge":[id],"knowledge_versions":{id.to_string():1}}),
    )?;
    let page = store.experience_library(1, "none", "reflection", "写作建议", "applied", 0)?;
    assert_eq!(page["total"], 1);
    let row = &page["items"][0];
    assert_eq!(row["applied"], 1);
    assert_eq!(row["recalled"], 2);
    assert!(row["updated_at"].is_i64());
    assert!(row.get("scope").is_none());
    assert_eq!(
        store.experience_library(2, "all", "", "", "recent", 0)?["total"],
        0
    );
    assert!(!store.manage_experience(2, id, run, 1, None)?);
    assert!(!store.manage_experience(1, id, other, 1, None)?);
    assert!(store.manage_experience(1, id, run, 1, Some(("检查", "逐项核对")))?);
    assert!(!store.manage_experience(1, id, run, 1, None)?);
    let row = &list(&store)?["items"][0];
    assert_eq!(row["origin"], "manual_edit");
    assert_eq!(row["version"], 2);
    assert_eq!(row["tags"], json!(["写作建议"]));
    assert_eq!(row["recalled"], 0);
    assert_eq!(row["applied"], 0);
    Ok(())
}

#[test]
fn corrections_keep_restrictions_and_forgetting_erases_prior_versions() -> Result<()> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let project = store.create_project("调研", None)?.id;
    let source = start(&store, Some(project), "a")?;
    let mut entry = seed();
    entry["ttl_seconds"] = json!(60);
    entry["task_only"] = json!(true);
    let item = &store.save_supervisor_knowledge(source, &json!([entry]))?[0];
    let id = item["id"].as_i64().unwrap();
    assert_eq!(
        store.experience_library(1, "none", "", "", "recent", 0)?["total"],
        0
    );
    assert_eq!(
        store.experience_library(1, &project.to_string(), "", "调研", "recent", 0)?["total"],
        1
    );
    assert!(
        store
            .manage_experience(1, id, source, 1, Some(("标题", "token=do-not-share")))
            .is_err()
    );
    assert!(store.manage_experience(1, id, source, 1, Some(("标题", "先核对来源")))?);
    let updated = &store.experience_library(1, "task", "", "核对来源", "recalled", 0)?["items"][0];
    assert_eq!(updated["task_id"], source);
    assert_eq!(updated["expires_at"], item["expires_at"]);
    let second = start(&store, Some(project), "a")?;
    assert!(store.supervisor_knowledge(second, "来源")?.is_empty());
    assert!(store.manage_experience(1, id, source, 2, None)?);
    assert_eq!(list(&store)?["total"], 0);
    let log = store.supervisor_learning_log(source)?;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0]["op"], "forget");
    assert_eq!(log[0]["origin"], "manual_edit");
    let db = store.db();
    assert!(
        !db.prepare("SELECT 1 FROM supervisor_knowledge_history WHERE content IS NOT NULL")?
            .exists([])?
    );
    assert!(
        !db.prepare("SELECT 1 FROM supervisor_knowledge_terms")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn revoked_sources_are_hidden_and_shared_updates_only_withdraw() -> Result<()> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let source = start(&store, None, "a")?;
    let device = uuid::Uuid::new_v4().to_string();
    store.sync_bind(Some(&device))?;
    let mut share = seed();
    share["share"] = json!("global");
    let records = store.save_supervisor_knowledge(source, &json!([share, share]))?;
    let id = records[0]["id"].as_i64().unwrap();
    let second = records[1]["id"].as_i64().unwrap();
    assert_eq!(
        store.experience_library(1, "global", "", "", "recent", 0)?["total"],
        2
    );
    assert!(store.manage_experience(1, id, source, 1, Some(("本地修正", "仅在本机保留")))?);
    assert!(store.manage_experience(1, second, source, 1, None)?);
    assert_eq!(
        store.db().query_row(
            "SELECT count(*) FROM sync_exports WHERE share IS NULL AND version=2",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    store.db().execute(
        "UPDATE agents SET preferences=?",
        [json!({"history_mode":"current"})],
    )?;
    assert_eq!(list(&store)?["total"], 0);
    assert!(!store.manage_experience(1, id, source, 2, None)?);
    Ok(())
}

#[test]
fn old_rows_have_no_synthetic_update_time_and_expired_items_are_removed() -> Result<()> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let source = start(&store, None, "a")?;
    let records = store.save_supervisor_knowledge(source, &json!([seed()]))?;
    let id = records[0]["id"].as_i64().unwrap();
    {
        let mut db = store.db();
        db.execute_batch(
            "DROP TRIGGER knowledge_recorded_at;
            ALTER TABLE supervisor_knowledge_history DROP COLUMN updated_at;
            PRAGMA user_version=18;",
        )?;
        crate::sqlite::migrations::apply(&mut db, "test")?;
    }
    let row = &list(&store)?["items"][0];
    assert!(row["source_at"].is_i64());
    assert!(row["updated_at"].is_null());
    store.db().execute(
        "UPDATE supervisor_knowledge SET expires_at=unixepoch()-1",
        [],
    )?;
    assert_eq!(list(&store)?["total"], 0);
    assert!(!store.manage_experience(1, id, source, 1, None)?);
    Ok(())
}

#[test]
fn imported_content_rechecked_when_read_edited_and_forget_requested() -> Result<()> {
    let store = SqliteStore::open(Path::new(":memory:"), "test")?;
    let source = start(&store, None, "a")?;
    let mut ids = vec![];
    for _ in 0..6 {
        ids.extend(
            store.save_supervisor_knowledge(source, &json!([seed(), seed(), seed(), seed()]))?,
        );
    }
    let id = ids[0]["id"].as_i64().unwrap();
    let hidden = ids[1]["id"].as_i64().unwrap();
    {
        let db = store.db();
        db.execute(
            "UPDATE supervisor_knowledge_history SET origin='manual_import'",
            [],
        )?;
        db.execute(
            "UPDATE supervisor_knowledge SET content='token=do-not-share' WHERE id=?",
            [hidden],
        )?;
    }
    let page = store.experience_library(1, "all", "imported", "", "oldest", 20)?;
    assert_eq!(page["total"], 23);
    assert_eq!(page["items"].as_array().unwrap().len(), 3);
    assert!(!page.to_string().contains("do-not-share"));
    assert_eq!(
        store.experience_library(1, "all", "imported", "do-not-share", "recent", 0)?["total"],
        0
    );
    assert!(!store.manage_experience(1, hidden, source, 1, Some(("不能写入", "未授权条目")))?);
    assert!(!store.manage_experience(1, hidden, source, 1, None)?);
    assert!(store.manage_experience(1, id, source, 1, Some(("人工核对", "核对统计区间")))?);
    let revised = store.experience_library(1, "all", "manual_edit", "", "recent", 0)?;
    assert_eq!(revised["total"], 1);
    assert_eq!(revised["items"][0]["source_run"], source);
    assert_eq!(revised["items"][0]["version"], 2);
    Ok(())
}
