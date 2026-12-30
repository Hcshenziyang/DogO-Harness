//! 仅用隔离内存库交换插件可见的 JSON，验证同步边界和调度召回。无账号、无网络。
use super::{Result, SqliteStore, Value, json};
use std::path::Path;

const A: &str = "00000000-0000-4000-8000-000000000001";
const B: &str = "00000000-0000-4000-8000-000000000002";
const C: &str = "00000000-0000-4000-8000-000000000003";

fn peer(device: &str) -> Result<SqliteStore> {
    let store = SqliteStore::open(Path::new(":memory:"), "fixture")?;
    store.sync_bind(Some(device))?;
    Ok(store)
}

fn task(store: &SqliteStore, project: Option<i64>, status: &str) -> Result<i64> {
    let chat = store.create(1, project)?.id;
    let run = store.create_run(chat, 1, None, "私有聊天内容", &json!({}))?;
    store.task_context(run, "fixture")?.unwrap();
    store.supervisor_record(
        run,
        &json!({"policy":{"enabled":true,"reflection":true,"version":"test"},"state":{}}),
        &Value::Null,
    )?;
    store.set_run_status(run, status, None, &[])?;
    Ok(run)
}

fn lesson(share: &str) -> Value {
    json!({"op":"create","kind":"验收","topic":"潮尺演练","content":"按琥珀组读数复核",
           "tags":["演练"],"ttl_seconds":0,"share":share})
}

fn body() -> Value {
    json!({"scope":"global","project":null,"expires_at":null,"kind":"验收",
           "topic":"潮尺演练","content":"按琥珀组读数复核","tags":["演练"]})
}

fn event(source: &str, seq: i64, change: &Value) -> Value {
    let mut out = change.clone();
    out["seq"] = json!(seq);
    out["device_id"] = json!(source);
    out
}

fn page(cursor: i64, events: &[Value]) -> Value {
    json!({"cursor":cursor,"more":false,"events":events})
}

fn receive(b: &SqliteStore, seq: i64, change: &Value) -> Result<()> {
    b.sync_accept(B, &b.sync_batch(B)?, &page(seq, &[event(A, seq, change)]))
}

#[test]
fn only_explicit_published_lessons_leave_a_device() -> Result<()> {
    let db = peer(A)?;
    db.sync_bind(None)?;
    let source = task(&db, None, "succeeded")?;
    db.save_supervisor_knowledge(source, &json!([lesson("global")]))?;
    db.sync_bind(Some(A))?;
    let mut default = lesson("local");
    default.as_object_mut().unwrap().remove("share");
    let mut private = lesson("global");
    private["task_only"] = json!(true);
    db.save_supervisor_knowledge(
        source,
        &json!([default, lesson("local"), private, lesson("project")]),
    )?;
    // 即便调度者请求全局共享，派生自任务私有经验的条目也不能扩大范围。
    let mut linked = lesson("global");
    linked["related"] = json!([db
        .supervisor_knowledge(source, "潮尺")?
        .into_iter()
        .find(|k| k["task_only"] == true)
        .unwrap()["id"]]);
    db.save_supervisor_knowledge(source, &json!([linked]))?;
    assert!(!db.sync_dirty()?);
    for text in [
        "Bearer fixture-only",
        "https://example.org",
        "/Users/person/project",
    ] {
        let mut bad = lesson("global");
        bad["content"] = json!(text);
        assert!(db.save_supervisor_knowledge(source, &json!([bad])).is_err());
    }
    assert!(
        db.save_supervisor_knowledge(source, &json!([lesson("invalid")]))
            .is_err()
    );
    let cancelled = task(&db, None, "running")?;
    db.stage_supervisor_knowledge(cancelled, 0, &json!([lesson("global")]))?;
    db.set_run_status(cancelled, "cancelled", None, &[])?;
    let current = task(&db, None, "running")?;
    db.stage_supervisor_knowledge(current, 0, &json!([lesson("global")]))?;
    assert_eq!(db.sync_batch(A)?, json!({"cursor":0,"changes":[]}));
    let chat = db.db().query_row(
        "SELECT conversation_id FROM runs WHERE id=?",
        [current],
        |r| r.get(0),
    )?;
    db.save_turn(
        crate::conversation::TurnMessages {
            conversation_id: chat,
            messages: &[
                json!({"type":"message","role":"user","content":"私有聊天内容"}),
                json!({"type":"message","role":"assistant","content":"私有回复"}),
            ],
        },
        db.read_messages(chat)?.1,
        1,
        current,
    )?;
    assert!(db.sync_dirty()?);
    let out = db.sync_batch(A)?;
    let key = out["changes"][0]["key"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(key).is_ok());
    assert_eq!(
        out,
        json!({"cursor":0,"changes":[{"key":key,"version":1,"body":body()}]})
    );
    assert!(!db.sync_summary()?.to_string().contains("琥珀"));
    Ok(())
}

#[test]
fn received_knowledge_is_only_a_reference_and_remains_permission_gated() -> Result<()> {
    let a = peer(A)?;
    let b = peer(B)?;
    let source = task(&a, None, "succeeded")?;
    a.save_supervisor_knowledge(source, &json!([lesson("global")]))?;
    let send = a.sync_batch(A)?;
    receive(&b, 1, &send["changes"][0])?;
    let active = task(&b, None, "running")?;
    let lookup = || b.supervisor_knowledge(active, "潮尺");
    let found = lookup()?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["source"], "shared");
    assert_eq!(found[0]["content"], body()["content"]);
    assert!(found[0].get("source_run").is_none());
    assert!(found[0].get("device_id").is_none());
    assert!(b.supervisor_knowledge(active, "无关检索")?.is_empty());
    assert!(!b.sync_dirty()?);
    let own = task(&b, None, "succeeded")?;
    let forget = json!([{"op":"forget","id":found[0]["id"],"version":found[0]["version"]}]);
    assert!(b.save_supervisor_knowledge(own, &forget).is_err());
    let previous = b.sync_batch(B)?;
    b.sync_configure(false, &json!({}))?;
    assert!(lookup()?.is_empty());
    assert!(b.sync_batch(B).is_err());
    assert!(b.sync_accept(B, &previous, &page(1, &[])).is_err());
    b.sync_configure(true, &json!({}))?;
    assert_eq!(lookup()?[0]["id"], found[0]["id"]);
    b.db().execute(
        "UPDATE agents SET preferences=json_object('history_mode','current')",
        [],
    )?;
    assert!(lookup()?.is_empty());
    b.db().execute("UPDATE agents SET preferences='{}'", [])?;
    b.sync_bind(Some(C))?;
    assert_eq!(b.sync_summary()?["received"], 0);
    assert!(lookup()?.is_empty());
    assert!(b.sync_batch(B).is_err());
    assert_eq!(b.sync_batch(C)?, json!({"cursor":0,"changes":[]}));
    Ok(())
}

#[test]
fn project_aliases_require_explicit_mapping_on_both_devices() -> Result<()> {
    let a = peer(A)?;
    let b = peer(B)?;
    let src = a.create_project("source", None)?.id;
    let wrong = b.create_project("other", None)?.id;
    let dest = b.create_project("destination", None)?.id;
    assert_eq!(src, wrong);
    assert_ne!(src, dest);
    let alias = |id: i64| json!({id.to_string():"portable"});
    a.sync_configure(true, &alias(src))?;
    let run = task(&a, Some(src), "succeeded")?;
    a.save_supervisor_knowledge(run, &json!([lesson("project")]))?;
    let batch = a.sync_batch(A)?;
    let first = &batch["changes"][0];
    assert_eq!(first["body"]["project"], "portable");
    receive(&b, 1, first)?;
    let correct = task(&b, Some(dest), "running")?;
    let other = task(&b, Some(wrong), "running")?;
    assert!(b.supervisor_knowledge(correct, "潮尺")?.is_empty());
    for bad in [
        json!({dest.to_string():"/private/project"}),
        json!({"999":"unbound"}),
        json!({dest.to_string():"duplicated",wrong.to_string():"duplicated"}),
    ] {
        assert!(b.sync_configure(true, &bad).is_err());
    }
    b.sync_configure(true, &alias(dest))?;
    assert!(b.supervisor_knowledge(other, "潮尺")?.is_empty());
    assert_eq!(b.supervisor_knowledge(correct, "潮尺")?.len(), 1);
    b.sync_configure(true, &json!({}))?;
    assert!(b.supervisor_knowledge(correct, "潮尺")?.is_empty());
    a.sync_accept(A, &batch, &page(1, &[event(A, 1, first)]))?;
    assert_eq!(a.sync_summary()?["received"], 0);
    a.sync_configure(true, &json!({}))?;
    let withdrawn = &a.sync_batch(A)?["changes"][0];
    assert_eq!(
        withdrawn,
        &json!({"key":first["key"],"version":2,"body":null})
    );
    receive(&b, 2, withdrawn)?;
    b.sync_configure(true, &alias(dest))?;
    assert!(b.supervisor_knowledge(correct, "潮尺")?.is_empty());
    Ok(())
}

#[test]
fn pages_are_atomic_and_versions_are_isolated_by_origin() -> Result<()> {
    let b = peer(B)?;
    let active = task(&b, None, "running")?;
    let own = task(&b, None, "succeeded")?;
    b.save_supervisor_knowledge(own, &json!([lesson("global")]))?;
    let initial = b.sync_batch(B)?;
    let mut first = initial["changes"][0].clone();
    first["body"]["content"] = json!("甲设备已复核");
    let valid = event(A, 1, &first);
    for (field, value) in [
        ("messages", json!(["私有消息"])),
        ("content", json!("Bearer fixture-only")),
        ("project", json!("unexpected")),
        ("kind", json!("harness_core")),
        ("expires_at", json!(-1)),
    ] {
        let mut malformed = event(C, 2, &first);
        malformed["body"][field] = value;
        assert!(
            b.sync_accept(B, &initial, &page(2, &[valid.clone(), malformed]))
                .is_err()
        );
        assert_eq!(b.sync_batch(B)?, initial);
        assert_eq!(b.sync_summary()?["received"], 0);
    }
    let mut second = event(C, 2, &first);
    second["body"]["content"] = json!("乙设备另有观点");
    let accepted = page(2, &[valid, second]);
    b.sync_accept(B, &initial, &accepted)?;
    assert!(!b.sync_dirty()?);
    assert!(b.sync_accept(B, &initial, &accepted).is_err());
    assert_eq!(b.sync_summary()?["received"], 2);
    let mut update = first.clone();
    update["version"] = json!(2);
    update["body"]["content"] = json!("甲设备已更新");
    receive(&b, 3, &update)?;
    receive(&b, 4, &first)?;
    first["body"] = Value::Null;
    receive(&b, 5, &first)?;
    let results = b.supervisor_knowledge(active, "潮尺")?;
    assert_eq!(results.len(), 3);
    for expected in ["甲设备已更新", "乙设备另有观点", "按琥珀组读数复核"] {
        assert!(results.iter().any(|r| r["content"] == expected));
    }
    assert!(b.sync_batch(B)?["changes"].as_array().unwrap().is_empty());
    Ok(())
}

#[test]
fn delayed_acknowledgement_cannot_swallow_an_edit_or_withdrawal() -> Result<()> {
    let db = peer(A)?;
    let run = task(&db, None, "succeeded")?;
    let id = db.save_supervisor_knowledge(run, &json!([lesson("global")]))?[0]["id"].clone();
    let first = db.sync_batch(A)?;
    let key = &first["changes"][0]["key"];
    let mut change = json!({"op":"update","id":id,"version":1,"topic":"潮尺演练","content":"核验后复查","share":"global"});
    db.save_supervisor_knowledge(run, &json!([change]))?;
    db.sync_accept(A, &first, &page(1, &[event(A, 1, &first["changes"][0])]))?;
    assert!(db.sync_dirty()?);
    let edited = db.sync_batch(A)?;
    assert_eq!(edited["changes"][0]["key"], *key);
    assert_eq!(edited["changes"][0]["version"], 2);
    assert_eq!(edited["changes"][0]["body"]["content"], "核验后复查");
    change["version"] = json!(2);
    change["content"] = json!("仅本机的新规则");
    change.as_object_mut().unwrap().remove("share");
    db.save_supervisor_knowledge(run, &json!([change]))?;
    db.sync_accept(A, &edited, &page(2, &[event(A, 2, &edited["changes"][0])]))?;
    let withdrawn = db.sync_batch(A)?;
    assert_eq!(
        withdrawn["changes"],
        json!([{"key":key,"version":3,"body":null}])
    );
    db.sync_accept(
        A,
        &withdrawn,
        &page(3, &[event(A, 3, &withdrawn["changes"][0])]),
    )?;
    assert!(!db.sync_dirty()?);
    assert_eq!(
        db.supervisor_knowledge(run, "潮尺")?[0]["content"],
        "仅本机的新规则"
    );
    Ok(())
}

#[test]
fn expiry_forget_and_source_revocation_propagate_without_body() -> Result<()> {
    for why in ["expire", "forget", "access", "delete"] {
        let a = peer(A)?;
        let b = peer(B)?;
        let src = task(&a, None, "succeeded")?;
        let dst = task(&b, None, "running")?;
        let id = a.save_supervisor_knowledge(src, &json!([lesson("global")]))?[0]["id"]
            .as_i64()
            .unwrap();
        let first = a.sync_batch(A)?;
        let entry = &first["changes"][0];
        receive(&b, 1, entry)?;
        a.sync_accept(A, &first, &page(1, &[event(A, 1, entry)]))?;
        match why {
            "expire" => {
                a.db().execute(
                    "UPDATE supervisor_knowledge SET expires_at=unixepoch() WHERE id=?",
                    [id],
                )?;
            }
            "forget" => {
                a.save_supervisor_knowledge(src, &json!([{"op":"forget","id":id,"version":1}]))?;
            }
            "access" => {
                a.db().execute(
                    "UPDATE agents SET preferences=json_object('history_mode','dialogue')",
                    [],
                )?;
            }
            _ => {
                a.db()
                    .execute("UPDATE runs SET detached=1 WHERE id=?", [src])?;
            }
        }
        let withdrawn = &a.sync_batch(A)?["changes"][0];
        assert_eq!(
            withdrawn,
            &json!({"key":entry["key"],"version":2,"body":null}),
            "{why}"
        );
        receive(&b, 2, withdrawn)?;
        assert_eq!(b.sync_summary()?["received"], 0);
        assert!(b.supervisor_knowledge(dst, "潮尺")?.is_empty());
        assert!(!b.db().prepare("SELECT 1 FROM sync_terms")?.exists([])?);
    }
    Ok(())
}

#[test]
fn received_expiry_is_enforced_before_next_network_exchange() -> Result<()> {
    let b = peer(B)?;
    let active = task(&b, None, "running")?;
    let mut entry = json!({"key":A,"version":1,"body":body()});
    entry["body"]["expires_at"] = json!(1);
    receive(&b, 1, &entry)?;
    assert_eq!(b.sync_summary()?["received"], 0);
    assert!(b.supervisor_knowledge(active, "潮尺")?.is_empty());
    b.sync_batch(B)?;
    assert!(!b.db().prepare("SELECT 1 FROM sync_terms")?.exists([])?);
    entry["body"]["expires_at"] = Value::Null;
    receive(&b, 2, &entry)?;
    assert!(b.supervisor_knowledge(active, "潮尺")?.is_empty());
    Ok(())
}

#[test]
fn tombstones_block_replayed_bodies_even_when_withdrawal_arrives_first() -> Result<()> {
    let b = peer(B)?;
    let active = task(&b, None, "running")?;
    for (index, key) in [A, C].iter().enumerate() {
        let seq = index as i64 * 4;
        if index == 1 {
            receive(&b, seq, &json!({"key":key,"version":1,"body":body()}))?;
        }
        receive(&b, seq + 1, &json!({"key":key,"version":2,"body":null}))?;
        // 换页时游标可以更大，不能据此恢复旧版本或相同版本的正文。
        for version in [1, 2] {
            receive(
                &b,
                seq + 1 + version,
                &json!({"key":key,"version":version,"body":body()}),
            )?;
        }
        assert_eq!(b.sync_summary()?["received"], 0);
        assert!(b.supervisor_knowledge(active, "潮尺")?.is_empty());
        assert!(!b.db().prepare("SELECT 1 FROM sync_terms")?.exists([])?);
    }
    receive(&b, 8, &json!({"key":A,"version":3,"body":body()}))?;
    assert_eq!(b.supervisor_knowledge(active, "潮尺")?[0]["version"], 3);
    Ok(())
}

#[test]
fn restart_keeps_pending_edits_but_unlink_never_moves_them_to_another_identity() -> Result<()> {
    let db = peer(A)?;
    let src = task(&db, None, "succeeded")?;
    db.save_supervisor_knowledge(src, &json!([lesson("global")]))?;
    let outgoing = db.sync_batch(A)?;
    db.sync_configure(false, &json!({}))?;
    db.save_supervisor_knowledge(src, &json!([lesson("global")]))?;
    db.sync_bind(Some(A))?;
    assert_eq!(db.sync_summary()?["enabled"], false);
    assert!(!db.sync_dirty()?);
    db.sync_configure(true, &json!({}))?;
    assert_eq!(db.sync_batch(A)?, outgoing);
    db.sync_bind(None)?;
    assert_eq!(db.sync_summary()?["paired"], false);
    db.sync_bind(Some(B))?;
    assert!(db.sync_accept(A, &outgoing, &page(0, &[])).is_err());
    assert_eq!(db.sync_batch(B)?, json!({"cursor":0,"changes":[]}));
    assert_eq!(db.supervisor_knowledge(src, "潮尺")?.len(), 2);
    Ok(())
}

#[test]
fn shared_suggestions_can_only_be_read_by_the_user() -> Result<()> {
    let a = peer(A)?;
    let b = peer(B)?;
    let run = task(&a, None, "succeeded")?;
    a.save_supervisor_knowledge(
        run,
        &json!([lesson("global"),{"op":"propose","share":"global",
        "kind":"new_tool","topic":"只读复核表","content":"建议增加用于复核表格的只读能力"}]),
    )?;
    let request = a.sync_batch(A)?;
    let changes = request["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    let suggestion = changes
        .iter()
        .find(|x| x["body"]["record_type"] == "proposal")
        .unwrap();
    receive(&b, 1, suggestion)?;
    let check = task(&b, None, "running")?;
    assert!(b.supervisor_knowledge(check, "只读复核表")?.is_empty());
    let items = b.sync_items()?;
    assert_eq!(items["items"][0]["record_type"], "proposal");
    assert_eq!(items["items"][0]["direction"], "received");
    assert_eq!(a.sync_items()?["items"].as_array().unwrap().len(), 2);
    assert!(!items.to_string().contains("私有聊天内容"));
    assert!(b.sync_batch(B)?["changes"].as_array().unwrap().is_empty());
    Ok(())
}
