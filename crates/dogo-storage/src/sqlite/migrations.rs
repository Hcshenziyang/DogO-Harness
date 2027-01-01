//! v0 为首次引入版本号前的库。每次升级在同一事务内提交结构、回填和版本号。
use super::{
    conversations, deliveries, knowledge, permissions, projects, recovery, runs, search, timeline,
    tools, transcript,
};
use crate::agent::DEFAULT_AGENT_ID;
use rusqlite::{Connection, Result, Transaction, params};

pub(super) const VERSION: i64 = 19;

pub(super) fn version(db: &Connection) -> Result<i64> {
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(0..=VERSION).contains(&version) {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA),
            Some(format!(
                "不支持数据库版本 {version}，当前支持至 v{VERSION}，请先更新 DogO"
            )),
        ));
    }
    Ok(version)
}

pub(super) fn apply(db: &mut Connection, default_model: &str) -> Result<()> {
    let old = version(db)?;
    if (5..VERSION).contains(&old) || (old < 5 && db.table_exists(None, "global_agent")?) {
        super::backup::before_upgrade(db, (old + 1).max(5))?;
    }
    let tx = db.transaction()?;
    if old == 0 {
        baseline(&tx, default_model)?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    upgrade(&tx, old)?;
    // 这些操作每次启动都要做，不能因跳过一次性迁移而漏掉崩溃恢复。
    transcript::archive_missing(&tx)?;
    // 每次启动须由本机获准加载的插件重新绑定设备。
    tx.execute("UPDATE sync_state SET active=0 WHERE active=1", [])?;
    tx.commit()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")
}

/// 普通升级和已校验的备份副本使用同一套增量迁移。旧原图不重编码。
pub(super) fn upgrade(tx: &Transaction<'_>, old: i64) -> Result<()> {
    if old < 2 {
        search::install(tx)?;
        tx.pragma_update(None, "user_version", 2)?;
    }
    if old < 3 {
        tx.execute_batch("ALTER TABLE conversation_images ADD COLUMN preview BLOB;")?;
        tx.pragma_update(None, "user_version", 3)?;
    }
    if old < 4 {
        super::supervisor::install(tx)?;
        tx.pragma_update(None, "user_version", 4)?;
    }
    if old < 5 {
        if tx.table_exists(None, "global_agent")? {
            retire_collaboration(tx)?;
        }
        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS single_executor ON agents(deleted) WHERE deleted=0;",
        )?;
        if !tx.column_exists(None, "run_requests", "resume_mode")? {
            tx.execute_batch(
                "ALTER TABLE run_requests ADD COLUMN resume_mode TEXT
                CHECK(resume_mode IN ('read_only','manual','workspace','full'));",
            )?;
        }
        tx.pragma_update(None, "user_version", 5)?;
    }
    if old < 6 {
        super::tasks::install(tx)?;
        tx.pragma_update(None, "user_version", 6)?;
    }
    if old < 7 {
        // 删除自动决策已接手的参数。旧固定技能仅保留原白名单，不能扩大授权。
        tx.execute_batch(
            "UPDATE agents SET preferences=json_remove(preferences,
                '$.history_turns','$.context_kib','$.summarize','$.personal_notes','$.project_notes')
             WHERE json_valid(preferences);
             UPDATE agents SET preferences=json_set(preferences,'$.skill_mode','selected')
             WHERE json_valid(preferences) AND json_extract(preferences,'$.skill_mode')='pinned';
             UPDATE supervisor_states SET state=json_remove(state,
                '$.policy.interval_steps','$.policy.interval_secs','$.policy.max_decisions',
                '$.policy.repeat_batches','$.policy.failure_batches','$.policy.on_finish')
             WHERE json_valid(state);",
        )?;
        if let Some(root) = super::supervisor::data_root(tx) {
            super::supervisor::upgrade_policy(&root)?;
        }
        tx.pragma_update(None, "user_version", 7)?;
    }
    if old < 8 {
        // 分支总结、比较等没有运行步骤，只保留每个来源和模型的 UTC 月累计。
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS auxiliary_usage (
                month TEXT NOT NULL DEFAULT (strftime('%Y-%m','now')),
                provider TEXT NOT NULL, model TEXT NOT NULL,
                requests INTEGER NOT NULL, tokens INTEGER NOT NULL,
                estimated INTEGER NOT NULL, usd REAL,
                PRIMARY KEY(month,provider,model)
             ) STRICT, WITHOUT ROWID;",
        )?;
        tx.pragma_update(None, "user_version", 8)?;
    }
    if old < 9 {
        // 旧消息不重新分类，避免重排历史位置、既有分支或断点。新表仅接收升级后的增量。
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS agent_traces(
                id INTEGER PRIMARY KEY,
                run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                lane TEXT NOT NULL, step_cursor INTEGER NOT NULL, event_cursor INTEGER NOT NULL,
                payload TEXT NOT NULL CHECK(json_valid(payload))
             ) STRICT;
             CREATE INDEX IF NOT EXISTS agent_trace_order ON agent_traces(run_id,id);
             CREATE TABLE IF NOT EXISTS supervisor_suggestions(
                run_id INTEGER PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
                version TEXT NOT NULL, tags TEXT NOT NULL CHECK(json_valid(tags))
             ) STRICT;",
        )?;
        tx.pragma_update(None, "user_version", 9)?;
    }
    if old < 11 || !tx.table_exists(None, "supervisor_knowledge_terms")? {
        super::supervisor::install_knowledge(tx)?;
        tx.pragma_update(None, "user_version", 11)?;
    }
    if old < 12 || !tx.table_exists(None, "run_discussions")? {
        super::discussions::install(tx)?;
        tx.pragma_update(None, "user_version", 12)?;
    }
    let had_agents = tx.table_exists(None, "discussion_agents")?;
    if old < 13 || !had_agents {
        super::discussions::workers::install(tx)?;
        tx.pragma_update(None, "user_version", 13)?;
    }
    if old < 14 || !tx.table_exists(None, "supervisor_proposal_reviews")? {
        // 人工评估与模型提交的原文分开。历史提议无需回填，缺少评估记录即待评估。
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS supervisor_proposal_reviews(
                proposal_id INTEGER PRIMARY KEY REFERENCES supervisor_proposals(id) ON DELETE CASCADE,
                status TEXT NOT NULL CHECK(status IN ('pending','accepted','declined'))
             ) STRICT;",
        )?;
        tx.pragma_update(None, "user_version", 14)?;
    }
    if !tx.column_exists(None, "agent_tool_settings", "web_search")? {
        tx.execute_batch("ALTER TABLE agent_tool_settings ADD COLUMN web_search INTEGER CHECK(web_search IN (0,1));")?;
    }
    if old < 15 {
        tx.pragma_update(None, "user_version", 15)?;
    }
    if old < 16 {
        tx.execute_batch(include_str!("supervisor/knowledge/sync.sql"))?;
        tx.pragma_update(None, "user_version", 16)?;
    }
    if old < 17 {
        if had_agents {
            super::discussions::workers::upgrade_statuses(tx)?;
        }
        tx.pragma_update(None, "user_version", 17)?;
    }
    if old < 18 {
        recovery::install_resume_boundaries(tx)?;
        if !tx.column_exists(None, "task_rounds", "continued_from")? {
            tx.execute_batch("ALTER TABLE task_rounds ADD COLUMN continued_from INTEGER REFERENCES runs(id) ON DELETE SET NULL;")?;
        }
        tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS task_successor ON task_rounds(continued_from) WHERE continued_from IS NOT NULL;")?;
        tx.pragma_update(None, "user_version", 18)?;
    }
    if old < 19 {
        // 历史版本没有精确发布时间，不以来源任务时间或升级时间替代。
        if !tx.column_exists(None, "supervisor_knowledge_history", "updated_at")? {
            tx.execute_batch(
                "ALTER TABLE supervisor_knowledge_history ADD COLUMN updated_at INTEGER;",
            )?;
        }
        tx.execute_batch(include_str!("supervisor/knowledge/library.sql"))?;
        tx.pragma_update(None, "user_version", 19)?;
    }
    if old < VERSION && tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
            Some("数据库升级时发现失效的外键，已回滚".into()),
        ));
    }
    Ok(())
}

/// v5 只保留一个可执行身份。已归档身份仍可作历史记录的外键，不能读出授权、发起或恢复任务。
fn retire_collaboration(db: &Connection) -> Result<()> {
    let selected: i64 = db.query_row(
        "SELECT id FROM agents WHERE deleted=0 ORDER BY id IS
             (SELECT agent_id FROM global_agent WHERE singleton=1) DESC,id LIMIT 1",
        [],
        |row| row.get(0),
    )?;
    db.execute("UPDATE agents SET deleted=1 WHERE id<>?", [selected])?;
    if db.column_exists(None, "agents", "name")? {
        db.execute_batch("ALTER TABLE agents DROP COLUMN name;")?;
    }
    retire_targets(db, selected)?;
    db.execute_batch(
        "UPDATE agents SET preferences=json_remove(preferences,
            '$.role','$.teammates','$.allow_temporary','$.temporary_models','$.workflow',
            '$.auto_split','$.verification','$.preview_only','$.git_worktrees','$.resolver',
            '$.max_depth','$.share_dialogue','$.quick','$.max_parallel','$.step_limit',
            '$.timeout_seconds','$.token_limit') WHERE json_valid(preferences);
         UPDATE execution_rules SET rules=json_remove(rules,'$.child_commands','$.child_mcp');
         UPDATE run_requests SET payload=json_remove(payload,'$.agent_id')
             WHERE json_valid(payload) AND json_type(payload,'$.agent_id') IS NOT NULL;
         DELETE FROM command_grants;
         DELETE FROM mcp_profile_keys WHERE binding_id IN
            (SELECT b.id FROM mcp_bindings b JOIN agents a ON a.id=b.agent_id WHERE a.deleted<>0);
         DELETE FROM mcp_bindings WHERE agent_id IN (SELECT id FROM agents WHERE deleted<>0);
         DROP TABLE IF EXISTS schedules;
         DELETE FROM execution_rules WHERE agent_id IN (SELECT id FROM agents WHERE deleted<>0);
         DELETE FROM agent_tool_settings WHERE agent_id IN (SELECT id FROM agents WHERE deleted<>0);
         DROP TABLE global_agent;
         DROP TABLE IF EXISTS local_default_agents;
         DROP TABLE IF EXISTS run_assistance;
         DROP TABLE IF EXISTS assistance_groups;
         DROP TABLE IF EXISTS workflow_proposals;
         DROP TABLE IF EXISTS promoted_roles;
         DROP TABLE IF EXISTS node_attempts;
         DROP TABLE IF EXISTS task_nodes;
         DROP TABLE IF EXISTS session_records;
         DROP TRIGGER IF EXISTS task_detach;
         DROP TABLE IF EXISTS task_candidates;
         DROP TABLE IF EXISTS task_runs;
         DROP TABLE IF EXISTS task_plans;",
    )?;
    if db.column_exists(None, "conversations", "parent_conversation_id")? {
        // 旧协作内部会话只作为归档保留，不再产生消息回流、待执行操作或自动恢复。
        db.execute_batch(
            "UPDATE runs SET detached=1,
                 status=CASE WHEN status IN ('queued','running','stopping','paused') THEN 'interrupted' ELSE status END
               WHERE conversation_id IN (SELECT id FROM conversations WHERE parent_conversation_id IS NOT NULL)
                  OR agent_id IN (SELECT id FROM agents WHERE deleted<>0);
             DELETE FROM run_returns WHERE run IN (SELECT id FROM runs WHERE detached);
             DELETE FROM session_deliveries WHERE chat IN
                (SELECT id FROM conversations WHERE parent_conversation_id IS NOT NULL);
             UPDATE conversations SET archived=1 WHERE parent_conversation_id IS NOT NULL;
             DROP INDEX IF EXISTS conversations_sidebar;
             DROP INDEX IF EXISTS conversations_parent;
             ALTER TABLE conversations DROP COLUMN parent_call_id;
             ALTER TABLE conversations DROP COLUMN parent_conversation_id;
             CREATE INDEX conversations_sidebar ON conversations(archived,pinned DESC,updated_at DESC,id DESC);",
        )?;
    }
    if db.column_exists(None, "session_deliveries", "delegation")? {
        db.execute_batch(
            "DROP TRIGGER IF EXISTS delivery_deleted;
             DELETE FROM session_deliveries WHERE source='delegation';
             ALTER TABLE session_deliveries DROP COLUMN delegation;",
        )?;
        deliveries::init(db)?;
    }
    if db.column_exists(None, "agent_tool_settings", "delegate_task")? {
        db.execute_batch("ALTER TABLE agent_tool_settings DROP COLUMN delegate_task;")?;
    }
    if db.column_exists(None, "run_checkpoints", "workflow")? {
        db.execute_batch("ALTER TABLE run_checkpoints DROP COLUMN workflow;")?;
    }
    Ok(())
}

/// 旧计划不能将停用身份的权限或跨会话执行请求转交给 DogO。
/// 只保留当前身份的正常计划；其余暂停并向管理页展示原因。
fn retire_targets(db: &Connection, selected: i64) -> Result<()> {
    db.execute(
        "UPDATE trigger_plans SET due=0, error='执行身份或回传方式已失效，请重新设置计划'
         WHERE CASE WHEN json_valid(config) THEN
            coalesce(json_extract(config,'$.destination.target.agent_id'),?1)<>?1
            OR coalesce(json_extract(config,'$.on_finish.target.agent_id'),?1)<>?1
            OR json_extract(config,'$.on_finish.action')='run'
            OR EXISTS(SELECT 1 FROM conversations c WHERE c.default_agent_id<>?1 AND c.id IN
                (json_extract(config,'$.destination.target.conversation_id'),json_extract(config,'$.on_finish.target.conversation_id')))
         ELSE 1 END",
        [selected],
    )?;
    migrate_trigger_receipts(db)?;
    db.execute_batch(
        "UPDATE trigger_plans SET config=json_remove(config,'$.destination.target.agent_id','$.on_finish.target.agent_id')
           WHERE json_valid(config);",
    )?;
    // 禁止在原授权丢失后由到期队列或恢复触发器再次排入回传。
    db.execute(
        "DELETE FROM run_returns WHERE coalesce(json_extract(target,'$.target.agent_id'),?1)<>?1
           OR json_extract(target,'$.action')='run'
           OR EXISTS(SELECT 1 FROM conversations c WHERE c.default_agent_id<>?1 AND c.id=json_extract(target,'$.target.conversation_id'))",
        [selected],
    )?;
    db.execute_batch("UPDATE run_returns SET target=json_remove(target,'$.target.agent_id');")
}

/// 同日启动或重启补发仍应认出原投递。仅在旧内容及摘要精确匹配时翻译成新摘要。
fn migrate_trigger_receipts(db: &Connection) -> Result<()> {
    use serde_json::{Value, json};
    let mut select = db.prepare(
        "SELECT d.id,d.stable_key,d.request_hash,d.replace_key,d.expires,p.config
           FROM session_deliveries d JOIN trigger_plans p
           ON d.source=p.source AND p.id=CAST(substr(d.stable_key,10) AS INTEGER)
           WHERE p.due IS NOT 0 AND d.body IS NOT NULL AND json_valid(p.config)
             AND ((p.source='greeting' AND d.stable_key GLOB 'greeting:*')
               OR (p.source='scheduler' AND d.stable_key GLOB 'schedule:*'))",
    )?;
    let mut rows = select.query([])?;
    let mut update = db.prepare("UPDATE session_deliveries SET request_hash=?2 WHERE id=?1")?;
    while let Some(row) = rows.next()? {
        let plan: Value = row.get(5)?;
        let input = json!({
            "key":row.get::<_,String>(1)?, "destination":plan["destination"],
            "text":plan["text"], "on_finish":plan["on_finish"],
            "supersede_key":row.get::<_,Option<String>>(3)?, "expires_at":row.get::<_,Option<i64>>(4)?
        });
        let mut request = json!([plan["project"], input]);
        let original: Vec<u8> = row.get(2)?;
        if original != deliveries::hash(&request)
            && original != deliveries::hash(&json!([plan["project"], input, null]))
        {
            continue;
        }
        for part in ["destination", "on_finish"] {
            if let Some(target) = request[1]
                .get_mut(part)
                .and_then(|v| v.get_mut("target"))
                .and_then(Value::as_object_mut)
            {
                target.remove("agent_id");
            }
        }
        update.execute(params![row.get::<_, i64>(0)?, deliveries::hash(&request)])?;
    }
    Ok(())
}

const CREATE_MESSAGES: &str = "CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY,
    conversation_id INTEGER NOT NULL REFERENCES conversations(id),
    agent_id INTEGER NOT NULL REFERENCES agents(id),
    position INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE (conversation_id, position)
);";

fn baseline(tx: &Transaction<'_>, default_model: &str) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS agents (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                model TEXT NOT NULL,
                instructions TEXT NOT NULL DEFAULT '',
                memory TEXT NOT NULL DEFAULT '',
                revision INTEGER NOT NULL DEFAULT 1,
                preferences TEXT NOT NULL DEFAULT '{}',
                deleted INTEGER NOT NULL DEFAULT 0
            );",
    )?;
    tx.execute(
        "INSERT INTO agents (id, model) SELECT ?1, ?2 WHERE NOT EXISTS(SELECT 1 FROM agents)",
        params![DEFAULT_AGENT_ID, default_model],
    )?;
    tx.execute_batch(
        "
            CREATE TABLE IF NOT EXISTS conversations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                default_agent_id INTEGER NOT NULL DEFAULT 1 REFERENCES agents(id),
                title TEXT,
                created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%d %H:%M:%f', 'now'))
            );
        ",
    )?;
    tx.execute_batch(CREATE_MESSAGES)?;
    tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS conversations_agent_updated
             ON conversations(default_agent_id, updated_at DESC, id DESC);
             CREATE INDEX IF NOT EXISTS messages_agent_conversation ON messages(agent_id, conversation_id);",
        )?;
    if !tx.column_exists(None, "messages", "context_scope")? {
        tx.execute_batch("ALTER TABLE messages ADD COLUMN context_scope TEXT")?;
    }
    projects::init(tx)?;
    conversations::init(tx)?;
    tools::init(tx)?;
    runs::init(tx)?;
    recovery::init(tx)?;
    timeline::init(tx)?;
    transcript::init(tx)?;
    knowledge::init(tx)?;
    deliveries::init(tx)?;
    permissions::init(tx)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn unversioned() -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        let tx = db.transaction()?;
        baseline(&tx, "original")?;
        tx.execute_batch("INSERT INTO conversations(id,title) VALUES(1,'保留');")?;
        tx.commit()?;
        Ok(db)
    }

    #[test]
    fn migration_from_v14_retains_existing_permissions_and_unset_search() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        apply(&mut db, "test")?;
        db.execute_batch("ALTER TABLE agent_tool_settings DROP COLUMN web_search;
              INSERT OR REPLACE INTO agent_tool_settings(agent_id,revision,memory_update,read_file,write_file,run_command)
              VALUES (1,8,0,1,0,1); PRAGMA user_version=14;")?;
        apply(&mut db, "test")?;
        let get = |db: &Connection| {
            db.query_row("SELECT revision,read_file,write_file,run_command,web_search FROM agent_tool_settings WHERE agent_id=1",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?,r.get::<_,bool>(2)?,r.get::<_,bool>(3)?,r.get::<_,Option<bool>>(4)?)))
        };
        assert_eq!(get(&db)?, (8, true, false, true, None));
        db.execute_batch("UPDATE agent_tool_settings SET web_search=0 WHERE agent_id=1;")?;
        apply(&mut db, "test")?;
        assert_eq!(get(&db)?.4, Some(false));
        Ok(())
    }

    #[test]
    fn backfill_and_reopen_keep_public_parts_and_archive_failed_turns() -> Result<()> {
        let mut db = unversioned()?;
        for (i, message) in [
            json!({"role":"user","content":"保留 Alpha"}),
            json!({"role":"assistant","content":[{"type":"output_text","text":"正文"},
                {"type":"refusal","refusal":"拒答"},{"type":"reasoning","text":"不可见"}]}),
            json!({"role":"assistant","type":"reasoning","content":"私密"}),
            json!({"type":"function_call_output","role":"assistant","content":"工具内部结果"}),
            json!({"role":"tool","content":"工具"}),
            json!({"role":"system","content":"系统指令"}),
            json!({"role":"user","content":[{"type":"input_image","text":"图片"}]}),
        ]
        .iter()
        .enumerate()
        {
            db.execute(
                "INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(1,1,?,?)",
                params![i as i64, message],
            )?;
        }
        apply(&mut db, "changed")?;
        assert_eq!(version(&db)?, VERSION);
        db.execute_batch(
            "INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(1,1,1,'q','failed');",
        )?;
        apply(&mut db, "changed")?;
        let bodies = db
            .prepare("SELECT body FROM message_search ORDER BY message_id,part")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(bodies, ["保留 alpha", "正文", "拒答"]);
        assert_eq!(
            db.query_row("SELECT model FROM agents WHERE id=1", [], |r| r
                .get::<_, String>(0))?,
            "original"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM run_failures", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(db.pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))?);
        Ok(())
    }

    #[test]
    fn version_three_keeps_user_data_and_history_when_adding_supervision() -> Result<()> {
        let mut db = unversioned()?;
        search::install(&db)?;
        db.execute_batch(
            "ALTER TABLE conversation_images ADD COLUMN preview BLOB;
             ALTER TABLE run_checkpoints ADD COLUMN workflow TEXT;
             CREATE TABLE global_agent(singleton INTEGER PRIMARY KEY,agent_id INTEGER);
             CREATE TABLE task_nodes(run_id INTEGER, ordinal INTEGER, result TEXT);
             INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(7,1,1,'问题','succeeded');
             INSERT INTO task_nodes VALUES(7,1,'历史答复');
             INSERT INTO messages(conversation_id,agent_id,position,payload)
               VALUES(1,1,0,'{\"role\":\"assistant\",\"content\":\"已完成\"}');
             UPDATE agents SET instructions='我的设置',
               preferences='{\"history_turns\":12,\"workflow\":[],\"teammates\":[2]}' WHERE id=1;
             PRAGMA user_version=3;",
        )?;
        for _ in 0..2 {
            apply(&mut db, "unused")?;
            assert_eq!(version(&db)?, VERSION);
            assert!(db.table_exists(None, "supervisor_states")?);
            assert!(db.table_exists(None, "supervisor_events")?);
            assert!(
                db.prepare(
                    "SELECT 1 FROM runs r JOIN agents a ON a.id=r.agent_id
                   JOIN messages m ON m.conversation_id=r.conversation_id
                 WHERE r.id=7 AND r.final_position IS NULL AND r.status='succeeded'
                   AND json_extract(m.payload,'$.content')='已完成'
                   AND a.instructions='我的设置'
                   AND json_extract(a.preferences,'$.history_turns') IS NULL
                   AND json_extract(a.preferences,'$.teammates') IS NULL"
                )?
                .exists([])?
            );
        }
        Ok(())
    }

    #[test]
    fn same_day_greeting_keeps_its_receipt_but_different_content_cannot_reuse_it() -> Result<()> {
        let db = unversioned()?;
        let old = json!({"target":{"type":"existing","conversation_id":1,"agent_id":1},"action":"notify","model_readable":false});
        db.execute("INSERT INTO trigger_plans(id,source,config) VALUES(1,'greeting',?)",
            [json!({"source":"greeting","project":null,"destination":old,"text":"欢迎","on_finish":null})])?;
        let mut body = json!({"key":"greeting:1:20270101","destination":old,"text":"欢迎","on_finish":null,
            "supersede_key":"plan:1","expires_at":null});
        db.execute("INSERT INTO session_deliveries(source,stable_key,request_hash,chat,agent,body,state,replace_key)
            VALUES('greeting','greeting:1:20270101',?,1,1,'欢迎','visible','plan:1')",
            [deliveries::hash(&json!([null,body,null]))])?;
        db.execute("INSERT INTO session_deliveries(source,stable_key,request_hash,chat,agent,body,state,replace_key)
            VALUES('greeting','greeting:1:20270102',?,1,1,'不同内容','visible','plan:1')",[vec![0u8;32]])?;
        retire_targets(&db, 1)?;
        body["destination"]["target"]
            .as_object_mut()
            .unwrap()
            .remove("agent_id");
        let hashes = db
            .prepare("SELECT request_hash FROM session_deliveries ORDER BY id")?
            .query_map([], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            hashes,
            [deliveries::hash(&json!([null, body])), vec![0u8; 32]]
        );
        Ok(())
    }

    #[test]
    fn v5_disables_retired_automation_targets_without_switching_executors() -> Result<()> {
        let mut db = unversioned()?;
        let tx = db.transaction()?;
        tx.execute_batch(r#"
            CREATE TABLE global_agent(singleton INTEGER PRIMARY KEY,agent_id INTEGER);
            INSERT INTO agents(id,model) VALUES(2,'retired');
            INSERT INTO conversations(id,default_agent_id) VALUES(2,2);
            INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(7,1,1,'继续','paused');
            INSERT INTO run_requests(run_id,conversation_id,payload) VALUES(7,1,'{"agent_id":1,"permission_mode":"read_only","message":"继续"}');
            INSERT INTO trigger_plans(id,source,due,config) VALUES
              (1,'scheduler',17,'{"destination":{"target":{"type":"new","agent_id":1}}}'),
              (2,'scheduler',17,'{"destination":{"target":{"type":"new","agent_id":2}}}'),
              (3,'greeting',NULL,'{"destination":{"target":{"type":"existing","conversation_id":2}}}'),
              (4,'scheduler',17,'{"destination":{"target":{"type":"new","agent_id":1}},"on_finish":{"action":"run"}}'),
              (5,'greeting',NULL,'{"destination":{"target":{"type":"existing","conversation_id":1}},"on_finish":{"action":"notify","target":{"type":"new","agent_id":1}}}');
            INSERT INTO run_returns(run,attempt,target) VALUES
              (7,1,'{"action":"notify","target":{"type":"new","agent_id":1}}'),
              (7,2,'{"action":"notify","target":{"type":"new","agent_id":2}}'),
              (7,3,'{"action":"run","target":{"type":"new","agent_id":1}}');
        "#)?;
        upgrade(&tx, 0)?;
        assert!(
            tx.prepare("SELECT 1 FROM trigger_plans WHERE id=1 AND due=17 AND error IS NULL")?
                .exists([])?
        );
        assert!(
            tx.prepare("SELECT 1 FROM trigger_plans WHERE id=5 AND due IS NULL AND error IS NULL")?
                .exists([])?
        );
        assert_eq!(
            tx.query_row(
                "SELECT count(*) FROM trigger_plans WHERE due=0 AND error IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            3
        );
        assert!(
            !tx.prepare("SELECT 1 FROM trigger_plans WHERE instr(config,'agent_id')>0")?
                .exists([])?
        );
        assert!(
            tx.prepare("SELECT 1 FROM run_returns WHERE attempt=1 AND instr(target,'agent_id')=0")?
                .exists([])?
        );
        assert!(
            !tx.prepare("SELECT 1 FROM run_returns WHERE attempt IN (2,3)")?
                .exists([])?
        );
        assert!(tx.prepare("SELECT 1 FROM run_requests WHERE run_id=7 AND json_type(payload,'$.agent_id') IS NULL AND json_extract(payload,'$.permission_mode')='read_only'")?.exists([])?);
        Ok(())
    }

    #[test]
    fn v4_cleanup_is_atomic_preserves_selected_settings_and_creates_one_private_copy() -> Result<()>
    {
        use crate::sqlite::SqliteStore;
        use std::{fs, os::unix::fs::MetadataExt};
        let dir = std::env::temp_dir().join(format!("dogo-upgrade-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("test.db");
        {
            let mut db = Connection::open(&path)?;
            apply(&mut db, "original")?;
            db.execute_batch(r#"
                DROP INDEX single_executor;
                ALTER TABLE agents ADD COLUMN name TEXT NOT NULL DEFAULT '旧名称';
                ALTER TABLE run_requests DROP COLUMN resume_mode;
                ALTER TABLE conversations ADD COLUMN parent_conversation_id INTEGER REFERENCES conversations(id) ON DELETE CASCADE;
                ALTER TABLE conversations ADD COLUMN parent_call_id TEXT CHECK((parent_conversation_id IS NULL)=(parent_call_id IS NULL));
                CREATE INDEX conversations_parent ON conversations(parent_conversation_id,id) WHERE parent_conversation_id IS NOT NULL;
                DROP INDEX conversations_sidebar;
                CREATE INDEX conversations_sidebar ON conversations(archived,pinned DESC,updated_at DESC,id DESC) WHERE parent_conversation_id IS NULL;
                ALTER TABLE agent_tool_settings ADD COLUMN delegate_task INTEGER NOT NULL DEFAULT 0;
                ALTER TABLE session_deliveries ADD COLUMN delegation TEXT;
                DROP TRIGGER delivery_deleted;
                CREATE TRIGGER delivery_deleted AFTER DELETE ON conversations BEGIN
                  UPDATE session_deliveries SET body=NULL,delegation=NULL,replace_key=NULL,state='deleted' WHERE chat=OLD.id;
                END;
                CREATE TABLE global_agent(singleton INTEGER PRIMARY KEY,agent_id INTEGER REFERENCES agents(id));
                CREATE TABLE task_plans(owner INTEGER, active INTEGER);
                INSERT INTO task_plans VALUES(1,1);
                CREATE TABLE session_records(title TEXT);
                INSERT INTO session_records VALUES('历史草稿');
                INSERT INTO agents(id,name,model,instructions,preferences) VALUES (2,'本机','selected','保留','{"history_turns":9,"role":"角色","quick":false}');
                INSERT INTO global_agent VALUES(1,2);
                INSERT INTO agent_tool_settings(agent_id,revision,memory_update,read_file,write_file,delegate_task) VALUES(1,1,1,1,1,1),(2,2,0,1,0,1);
                INSERT INTO execution_rules VALUES(2,'{"revision":2,"sandbox":true,"child_commands":true,"child_mcp":false}');
                INSERT INTO conversations(id,title,default_agent_id) VALUES(1,'主会话',2),(2,'分支',2);
                UPDATE conversations SET branch_parent_id=1,branch_start=1 WHERE id=2;
                INSERT INTO conversations(id,title,default_agent_id,parent_conversation_id,parent_call_id) VALUES(3,'项目复查',1,1,'child');
                INSERT INTO messages(conversation_id,agent_id,position,payload) VALUES(1,2,0,'{"role":"user","content":"保留此消息"}');
                INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(1,1,2,'保留','succeeded'),(2,3,1,'旧工作','paused');
                INSERT INTO file_changes(run_id,path,before,after,origin) VALUES(1,'a','before','after','direct');
                INSERT INTO workspaces(id,root) VALUES(1,'/tmp');
                INSERT INTO command_grants(workspace_id,agent_id,command,expires_at,isolated,scope) VALUES (1,2,'test',unixepoch()+30,1,'workspace');
                PRAGMA user_version=4;
            "#)?;
        }
        for _ in 0..2 {
            let store = SqliteStore::open(&path, "new")?;
            assert_eq!(store.default_agent()?, 2);
            let settings = store.agent(2)?.settings;
            assert_eq!(settings.model, "selected");
            assert_eq!(settings.instructions, "保留");
            assert!(settings.preferences.effort.is_empty());
            assert_eq!(store.info(2)?.branch_parent_id, Some(1));
            assert!(store.info(3)?.archived);
            assert_eq!(
                store.read_messages(1)?.0[0].payload["content"],
                "保留此消息"
            );
            assert_eq!(store.changes(1, 1, None)?["changes"][0]["path"], "a");
            assert!(store.tool_policy(2)?.read_file);
            assert!(!store.tool_policy(2)?.write_file);
            assert!(store.execution_rules(2)?.sandbox);
            assert!(store.grants(2)?.is_empty());
            let db = store.db();
            assert!(!super::conversations::busy(&db, 1)?);
            assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
            assert!(!db.table_exists(None, "global_agent")?);
            assert!(!db.column_exists(None, "agents", "name")?);
            assert!(!db.table_exists(None, "session_records")?);
            assert!(!db.table_exists(None, "task_plans")?);
            assert!(!db.column_exists(None, "agent_tool_settings", "delegate_task")?);
            assert!(!db.column_exists(None, "conversations", "parent_conversation_id")?);
            assert!(!db.column_exists(None, "session_deliveries", "delegation")?);
        }
        let copies = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("pre-v5-")
            })
            .collect::<Vec<_>>();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].metadata().unwrap().mode() & 0o777, 0o700);
        let copy = copies[0].join("dogoharness.sqlite3");
        assert_eq!(copy.metadata().unwrap().mode() & 0o777, 0o600);
        {
            let db = Connection::open(&copy)?;
            assert_eq!(version(&db)?, 4);
            assert_eq!(
                db.query_row("SELECT title FROM session_records", [], |r| r
                    .get::<_, String>(0))?,
                "历史草稿"
            );
        }
        fs::remove_dir_all(dir).unwrap();
        Ok(())
    }

    #[test]
    fn v7_keeps_step_usage_and_backs_up_only_once() -> Result<()> {
        use crate::sqlite::SqliteStore;
        use std::fs;
        let dir = std::env::temp_dir().join(format!("dogo-v7-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("test.db");
        {
            let mut db = Connection::open(&path)?;
            apply(&mut db, "test")?;
            db.execute_batch(r#"
                DROP TABLE auxiliary_usage;
                PRAGMA user_version=7;
                INSERT INTO conversations(id) VALUES(1);
                INSERT INTO runs(id,conversation_id,agent_id,input,status) VALUES(1,1,1,'q','succeeded');
                INSERT INTO run_steps(id,run_id,agent_id,kind,name,status) VALUES(1,1,1,'model','test','completed');
                INSERT INTO model_usage(step_id,provider,model,meter)
                    VALUES(1,'local','test','{"tokens":9,"estimated":false,"usd":0.25}');
            "#)?;
        }
        for expected in [9, 12] {
            let store = SqliteStore::open(&path, "test")?;
            assert_eq!(version(&store.db())?, VERSION);
            assert_eq!(store.usage()?["usage"][0]["tokens"], expected);
            assert_eq!(store.run_meter(1)?["tokens"], 9);
            if expected == 9 {
                store.add_auxiliary_usage(
                    "local",
                    "test",
                    &json!({"tokens":3,"estimated":true}),
                )?;
            }
        }
        let copies: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("pre-v8-")
            })
            .collect();
        assert_eq!(copies.len(), 1);
        let prior = Connection::open(copies[0].join("dogoharness.sqlite3"))?;
        assert_eq!(version(&prior)?, 7);
        assert!(!prior.table_exists(None, "auxiliary_usage")?);
        drop(prior);
        fs::remove_dir_all(dir).unwrap();
        Ok(())
    }

    #[test]
    fn failed_upgrade_rolls_back_and_future_versions_are_untouched() -> Result<()> {
        let mut db = unversioned()?;
        db.execute_batch("CREATE VIEW visible_message_parts AS SELECT 1")?;
        assert!(apply(&mut db, "test").is_err());
        assert_eq!(version(&db)?, 0);
        assert!(!db.table_exists(None, "message_search")?);
        db.execute_batch("DROP VIEW visible_message_parts; PRAGMA user_version=1;")?;
        apply(&mut db, "test")?;
        db.pragma_update(None, "user_version", VERSION + 1)?;
        assert!(
            apply(&mut db, "test")
                .unwrap_err()
                .to_string()
                .contains("版本")
        );
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            VERSION + 1
        );
        assert_eq!(
            db.query_row("SELECT title FROM conversations WHERE id=1", [], |r| r
                .get::<_, String>(
                0
            ))?,
            "保留"
        );
        Ok(())
    }
}
