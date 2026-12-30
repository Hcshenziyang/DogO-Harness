//! 桌面私有管道的本地快照。只处理数据库、文档和窗口草稿，不触碰项目文件和账户配置。
use super::SqliteStore;
use ring::digest::{Context, SHA256};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs,
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const DB: &str = "dogoharness.sqlite3";
const INDEX: &str = "DogO-backup.json";

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: BTreeMap<PathBuf, Vec<u8>>,
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

/// 一次性结构升级前的本机原始副本。它不属于可导出的应用备份。
pub(super) fn before_upgrade(db: &Connection, target: i64) -> rusqlite::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let Some(parent) = db
        .path()
        .filter(|s| !s.is_empty())
        .and_then(|s| Path::new(s).parent())
    else {
        return Ok(());
    };
    let dir = parent.join(format!("pre-v{target}-{}", Uuid::new_v4()));
    let copy = dir.join(DB);
    let prepare = || -> Result<()> {
        private_dir(&dir)?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&copy)?;
        let mut snapshot = Connection::open_with_flags(
            &copy,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        {
            let backup = Backup::new(db, &mut snapshot)?;
            if !matches!(backup.step(-1)?, StepResult::Done) {
                return Err("数据库正在使用，无法创建升级前副本".into());
            }
        }
        validate(&snapshot)?;
        Ok(())
    };
    prepare().map_err(|e| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(format!(
            "无法备份升级前的数据，已停止升级。{e}"
        ))))
    })
}

fn regular(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err("备份仅支持无链接的普通文件".into());
    }
    Ok(())
}

fn digest(path: &Path) -> Result<Vec<u8>> {
    regular(path)?;
    let mut file = fs::File::open(path)?;
    let mut hash = Context::new(&SHA256);
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finish().as_ref().to_vec())
}

fn drafts(root: &Path) -> Result<BTreeSet<PathBuf>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        if let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_prefix("window-"))
            .and_then(|s| s.strip_suffix(".json"))
            && (id == "main" || Uuid::parse_str(id).is_ok())
        {
            names.insert(name.into());
        }
    }
    Ok(names)
}

// 从实际目录枚举，清单内的路径永远不用于打开或写入文件。
fn copy_item(src: &Path, dst: &Path, relative: &Path, manifest: &mut Manifest) -> Result<()> {
    let from = src.join(relative);
    let to = dst.join(relative);
    if fs::symlink_metadata(&from)?.is_dir() {
        private_dir(&to)?;
        for child in fs::read_dir(from)? {
            copy_item(src, dst, &relative.join(child?.file_name()), manifest)?;
        }
    } else {
        regular(&from)?;
        fs::copy(from, &to)?;
        manifest.files.insert(relative.into(), digest(&to)?);
    }
    Ok(())
}

fn contents(src: &Path, dst: &Path, documents: &Path) -> Result<Manifest> {
    let mut manifest = Manifest {
        version: 1,
        files: BTreeMap::new(),
    };
    if !fs::symlink_metadata(src.join(documents))?.is_dir() {
        return Err("文档目录不完整".into());
    }
    copy_item(src, dst, documents, &mut manifest)?;
    for name in drafts(src)? {
        regular(&src.join(&name))?;
        copy_item(src, dst, &name, &mut manifest)?;
        let _: serde_json::Value = serde_json::from_slice(&fs::read(dst.join(name))?)?;
    }
    Ok(manifest)
}

fn validate(db: &Connection) -> Result<()> {
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    let active: i64 = db.query_row("SELECT count(*) FROM agents WHERE deleted=0", [], |row| {
        row.get(0)
    })?;
    if db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))? != "ok"
        || db.prepare("PRAGMA foreign_key_check")?.exists([])?
        || active == 0
        || (super::migrations::version(db)? >= 5 && active != 1)
    {
        return Err("备份数据库校验失败".into());
    }
    Ok(())
}

// 运行快照包含本机策略正文。只在导出的副本和恢复暂存库执行，保留调度事件用于审计。
fn omit_local_policy(snapshot: &Connection) -> Result<()> {
    // 导出的副本没有私有调度快照。将已有收权并入保存上限，防止恢复或继续时自动放宽。
    snapshot.execute_batch("PRAGMA secure_delete=ON;")?;
    let tx = snapshot.unchecked_transaction()?;
    {
        let mut lookup = tx.prepare(
            "SELECT q.run_id,q.resume_mode,json_extract(t.receipt,'$.limit')
            FROM task_rounds t JOIN run_requests q ON q.run_id=t.run_id
            WHERE json_extract(t.receipt,'$.limit') IS NOT NULL",
        )?;
        let mut save = tx.prepare("UPDATE run_requests SET resume_mode=? WHERE run_id=?")?;
        let limits = lookup
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (run, mode, limit) in limits {
            let restricted = super::tasks::effective(mode.as_deref(), Some(&limit));
            save.execute(rusqlite::params![restricted, run])?;
        }
    }
    tx.execute_batch(
        "UPDATE task_rounds SET candidate=NULL WHERE candidate IS NOT NULL;
        DELETE FROM discussion_agents;
        DELETE FROM supervisor_boards;
        DELETE FROM agent_traces;
        DELETE FROM supervisor_suggestions;
        DELETE FROM sync_state;
        DELETE FROM sync_exports;
        DELETE FROM sync_received;
        DELETE FROM supervisor_knowledge_pending;
        DELETE FROM supervisor_knowledge_publication;
        DELETE FROM supervisor_knowledge_terms;
        DELETE FROM supervisor_knowledge_sources;
        DELETE FROM supervisor_knowledge;
        DELETE FROM supervisor_knowledge_history;
        DELETE FROM supervisor_proposal_reviews;
        DELETE FROM supervisor_proposals;
        UPDATE supervisor_events SET event=json_remove(event,
          '$.applied_knowledge','$.recalled_knowledge','$.knowledge_versions','$.knowledge_reason','$.memory_write_count','$.memory_write_rejected')
          WHERE json_type(event,'$.applied_knowledge') IS NOT NULL
             OR json_type(event,'$.recalled_knowledge') IS NOT NULL
             OR json_type(event,'$.knowledge_versions') IS NOT NULL
             OR json_type(event,'$.knowledge_reason') IS NOT NULL
             OR json_type(event,'$.memory_write_count') IS NOT NULL
             OR json_type(event,'$.memory_write_rejected') IS NOT NULL;
        DELETE FROM supervisor_states;",
    )?;
    tx.commit()?;
    snapshot.execute_batch("VACUUM;")?;
    Ok(())
}

fn schema(db: &Connection) -> rusqlite::Result<Vec<(String, String, String)>> {
    db.prepare(
        "SELECT s.type,s.name,coalesce(p.name,'') FROM sqlite_schema s
                LEFT JOIN pragma_table_info(s.name) p ON s.type='table'
                WHERE s.name NOT LIKE 'sqlite_%'
                ORDER BY 1,2,3",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
    .collect()
}

impl SqliteStore {
    // 只允许处理桌面服务自己挂载的文档，备份目录不可嵌入被复制的文档树。
    fn backup_paths(&self) -> Result<(PathBuf, PathBuf)> {
        let root = std::env::current_dir()?.canonicalize()?;
        let docs = Path::new(self.documents.as_deref().ok_or("未挂载桌面文档")?);
        if docs.parent() != Some(&root) || docs.file_name().is_none() {
            return Err("文档目录必须位于本地数据目录内".into());
        }
        let file = self.db().path().ok_or("无法备份内存数据库")?.to_owned();
        let path = Path::new(&file).canonicalize()?;
        if path.starts_with(docs) || path.parent() != Some(&root) {
            return Err("仅支持数据目录内的本地数据库".into());
        }
        Ok((root, docs.file_name().unwrap().into()))
    }

    /// 创建私有目录，清单最后写入。SQLite 在线快照包含尚未合并的 WAL。
    pub fn backup_local(&self, parent: &Path) -> Result<PathBuf> {
        let (root, docs) = self.backup_paths()?;
        let parent = parent.canonicalize()?;
        if parent.starts_with(root.join(&docs)) {
            return Err("请选择文档目录以外的位置".into());
        }
        let out = parent.join(format!("DogO-Backup-{}", Uuid::new_v4()));
        private_dir(&out)?;
        let result = (|| -> Result<()> {
            let db = self.db();
            db.backup(
                rusqlite::MAIN_DB,
                out.join(DB),
                rusqlite::backup::NO_PROGRESS,
            )?;
            drop(db);
            {
                let snapshot =
                    Connection::open_with_flags(out.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                omit_local_policy(&snapshot)?;
                validate(&snapshot)?;
            }
            let mut manifest = contents(&root, &out, &docs)?;
            manifest.files.insert(DB.into(), digest(&out.join(DB))?);
            fs::write(out.join(INDEX), serde_json::to_vec_pretty(&manifest)?)?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_dir_all(out);
            return Err(error);
        }
        Ok(out)
    }

    /// 服务停止受理后执行。先校验私有副本，自动备份旧数据，再切换文档和 SQLite。
    pub fn restore_local(&self, selected: &Path) -> Result<PathBuf> {
        let (root, docs) = self.backup_paths()?;
        let source = selected.canonicalize()?;
        if source == root || source.starts_with(root.join(&docs)) {
            return Err("请选择独立的备份目录".into());
        }
        regular(&source.join(INDEX))?;
        let expected: Manifest = serde_json::from_slice(&fs::read(source.join(INDEX))?)?;
        if expected.version != 1 {
            return Err("不支持此备份版本".into());
        }
        let stage = root.join(format!(".restore-{}", Uuid::new_v4()));
        private_dir(&stage)?;
        let result = (|| -> Result<PathBuf> {
            let mut actual = contents(&source, &stage, &docs)?;
            regular(&source.join(DB))?;
            copy_item(&source, &stage, Path::new(DB), &mut actual)?;
            if actual.files != expected.files {
                return Err("备份不完整或校验值不匹配".into());
            }
            let mut snapshot =
                Connection::open_with_flags(stage.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            validate(&snapshot)?;
            // 只升级已验过清单的临时副本。旧备份必须具有完整的原表结构，升级后仍逐项核对。
            let version = super::migrations::version(&snapshot)?;
            if version < super::migrations::VERSION
                || !snapshot.table_exists(None, "supervisor_knowledge_terms")?
            {
                let tx = snapshot.transaction()?;
                super::migrations::upgrade(&tx, version)?;
                tx.commit()?;
                validate(&snapshot)?;
            }
            if schema(&snapshot)? != schema(&self.db())? {
                return Err("数据库结构不匹配，请使用相同版本的 DogO".into());
            }
            omit_local_policy(&snapshot)?;
            let before = self.backup_local(&root)?;
            let old = stage.join("previous");
            private_dir(&old)?;
            let mut current = drafts(&root)?;
            current.insert(docs.clone());
            let mut replacement = drafts(&stage)?;
            replacement.insert(docs);
            let mut moved = Vec::new();
            let swap = (|| -> Result<()> {
                for (names, from, to) in [(current, &root, &old), (replacement, &stage, &root)] {
                    for name in names {
                        let (a, b) = (from.join(&name), to.join(name));
                        fs::rename(&a, &b)?;
                        moved.push((a, b));
                    }
                }
                // SQLite 在整个复制完成前保留目标事务，失败自动回滚。
                let mut live = self.db();
                let backup = Backup::new(&snapshot, &mut live)?;
                if !matches!(backup.step(-1)?, StepResult::Done) {
                    return Err("数据库正在使用".into());
                }
                Ok(())
            })();
            if let Err(error) = swap {
                let mut failed = false;
                for (a, b) in moved.into_iter().rev() {
                    failed |= fs::rename(b, a).is_err();
                }
                return Err(format!(
                    "恢复失败，{}。原数据备份在 {}。{error}",
                    if failed {
                        "请从备份恢复"
                    } else {
                        "已回退"
                    },
                    before.display()
                )
                .into());
            }
            Ok(before)
        })();
        let _ = fs::remove_dir_all(stage);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_task_keeps_restrictions_and_evidence_without_local_policy() -> Result<()> {
        use serde_json::json;
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = store.create_run_with_images(
            chat,
            1,
            None,
            "work",
            &json!({"permission_mode":"workspace"}),
            &[],
            Some("workspace"),
        )?;
        store.supervisor_record(run,&json!({"policy":{"text":"private policy","version":"v1"},
            "state":{"limit":"read_only","decisions":1,"verification":{"status":"unverified","evidence_batches":[]}}}),&json!(null))?;
        store.record_agent_trace(
            run,
            "execute:1",
            &[json!({"role":"assistant", "content":"private draft"})],
        )?;
        store.test_connection().execute(
            "INSERT INTO supervisor_suggestions(run_id,version,tags) VALUES(?1,'v1','[]')",
            [run],
        )?;
        store.set_run_status(run, "paused", None, &[])?;
        let other = store.create(1, None)?.id;
        let source = store.create_run(other, 1, None, "learn", &json!({}))?;
        store.task_context(source, "scope")?.unwrap();
        store.supervisor_record(source,
            &json!({"policy":{"enabled":true,"reflection":true,"version":"v1"}}),
            &json!({"event":"decision","action":"continue","recalled_knowledge":[1],
                    "applied_knowledge":[1],"knowledge_versions":{"1":1},"knowledge_reason":"private reason"}))?;
        store.set_run_status(source, "running", None, &[])?;
        store.set_discussion_board(source, &json!({"private notes":"local"}))?;
        let id = store.enqueue_discussion(source, None, "question")?;
        let worker =
            store.start_discussion_agent(source, id, &json!({"message":"private assignment"}))?;
        assert!(store.update_discussion_agent(
            source,
            worker,
            "completed",
            &json!({"report":"local only"})
        )?);
        assert!(store.complete_discussion(
            source,
            id,
            &json!({"answer":"answer","reason":"discussion"}),
            None
        )?);
        store.set_run_status(source, "succeeded", None, &[])?;
        store.save_supervisor_knowledge(
            source,
            &json!([
                {"op":"create","kind":"experience","topic":"hint","content":"private learning"},
                {"op":"propose","kind":"harness_core","topic":"gap","content":"private proposal"}
            ]),
        )?;
        let proposal = store.supervisor_proposals(source)?[0]["id"]
            .as_i64()
            .unwrap();
        assert!(store.set_proposal_status(proposal, source, "accepted")?);
        store.db().execute_batch("PRAGMA trusted_schema=OFF")?;
        omit_local_policy(&store.db())?;
        assert_eq!(
            store.db().query_row(
                "SELECT event FROM supervisor_events WHERE run_id=?",
                [source],
                |r| r.get::<_, serde_json::Value>(0)
            )?,
            json!({"event":"decision","action":"continue","step_cursor":0,"groups_key":null})
        );
        assert_eq!(store.discussions(source)?[0]["answer"], "answer");
        for table in [
            "supervisor_boards",
            "discussion_agents",
            "agent_traces",
            "supervisor_suggestions",
            "supervisor_knowledge_terms",
            "supervisor_knowledge",
            "supervisor_knowledge_sources",
            "supervisor_knowledge_history",
            "supervisor_proposal_reviews",
            "supervisor_proposals",
        ] {
            assert!(
                !store
                    .test_connection()
                    .prepare(&format!("SELECT 1 FROM {table}"))?
                    .exists([])?
            );
        }
        assert!(store.supervisor_state(run)?.is_none());
        assert_eq!(
            store.resume_payload(chat, run)?.unwrap()["permission_mode"],
            "read_only"
        );
        let receipt = store.latest_task(chat)?.unwrap();
        assert_eq!(receipt["verification"]["status"], "unverified");
        assert_eq!(receipt["effective_mode"], "read_only");
        assert!(!receipt.to_string().contains("private policy"));
        Ok(())
    }

    #[test]
    fn backup_schema_requires_matching_tables_columns_and_triggers() -> Result<()> {
        let store = SqliteStore::open(Path::new(":memory:"), "test")?;
        let db = store.db();
        let baseline = schema(&db)?;
        db.execute_batch("CREATE TRIGGER unknown_hook AFTER INSERT ON runs BEGIN SELECT 1; END;")?;
        assert_ne!(schema(&db)?, baseline);
        db.execute_batch(
            "DROP TRIGGER unknown_hook; ALTER TABLE runs ADD COLUMN unexpected TEXT;",
        )?;
        assert_ne!(schema(&db)?, baseline);
        Ok(())
    }
}
