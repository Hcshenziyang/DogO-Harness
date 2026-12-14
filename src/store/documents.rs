//! 桌面端以 Markdown 为可编辑正文，SQLite 保留最近同步的内容和修订号。
//! 只在固定的数据根目录操作，拒绝目录跳转、符号链接和多重硬链接。
use super::SqliteStore;
use crate::tools::{Delta, document_changes, watched_text};
use rusqlite::{Connection, Result, Transaction, params};
use std::{io, path::Path};

fn failure(message: impl ToString) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(io::Error::other(message.to_string())))
}

pub(super) fn edit(path: String, old: &str, new: &str) -> Delta {
    Delta {
        path,
        before: Some(old.to_owned()),
        after: Some(new.to_owned()),
    }
}

impl SqliteStore {
    pub(crate) fn mount_documents(mut self, path: &Path) -> Result<Self> {
        if !path.is_absolute() {
            return Err(failure("记忆目录需要使用绝对路径"));
        }
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(path).map_err(failure)?;
        if path.is_symlink() {
            return Err(failure("记忆目录不能是符号链接"));
        }
        self.documents = Some(
            path.canonicalize()
                .map_err(failure)?
                .into_os_string()
                .into_string()
                .map_err(|_| failure("记忆目录无效"))?,
        );
        // 已有库先按 ID 迁移，启动不会覆盖用户手改的正文。
        let ids = |sql: &str| -> Result<Vec<i64>> {
            self.db()
                .prepare(sql)?
                .query_map([], |r| r.get(0))?
                .collect()
        };
        for id in ids("SELECT id FROM agents")? {
            // 单个文档损坏时保持其原样，使用对应助手时再报告错误，其他助手仍可正常启动。
            if self.agent(id).is_err() {
                eprintln!("助手 {id} 的记忆文档同步失败，请检查记忆目录");
            }
        }
        for id in ids("SELECT id FROM projects")? {
            if self.notebook(id).is_err() {
                eprintln!("项目 {id} 的笔记同步失败，请检查记忆目录");
            }
        }
        if self.index_text("personal/MEMORY.md", "", 16384).is_err() {
            eprintln!("个人共享记忆同步失败，请检查记忆目录");
        }
        Ok(self)
    }

    // 首次打开时从数据库建立入口文件。外部改动先参与版本比较，再允许界面或工具写回。
    pub(super) fn index_text(&self, path: &str, cached: &str, limit: usize) -> Result<String> {
        let Some(root) = &self.documents else {
            return Ok(cached.into());
        };
        match watched_text(root, path) {
            Ok(text) if text.len() <= limit => Ok(text),
            Ok(_) => Err(failure(format!("{path} 超过 {limit} 字节"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                document_changes(
                    &Default::default(),
                    root,
                    &[Delta {
                        path: path.into(),
                        before: None,
                        after: Some(cached.into()),
                    }],
                    || Ok(()),
                )
                .map_err(failure)?;
                Ok(cached.into())
            }
            Err(e) => Err(failure(format!("{path} 无法读取：{e}"))),
        }
    }

    pub(super) fn sync_agent(&self, db: &Connection, id: i64) -> Result<()> {
        if self.documents.is_none() {
            return Ok(());
        }
        let (rules, memory): (String, String) = db.query_row(
            "SELECT instructions,memory FROM agents WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let new_rules = self.index_text(&format!("agents/{id}/INSTRUCTIONS.md"), &rules, 65536)?;
        let new_memory = self.index_text(&format!("agents/{id}/MEMORY.md"), &memory, 16384)?;
        if new_memory.chars().count() > crate::agent::MEMORY_LIMIT {
            return Err(failure(format!(
                "agents/{id}/MEMORY.md 超过 4000 个字符，请拆分为补充文档"
            )));
        }
        if rules != new_rules || memory != new_memory {
            db.execute(
                "UPDATE agents SET instructions=?1,memory=?2,revision=revision+1 WHERE id=?3",
                params![new_rules, new_memory, id],
            )?;
        }
        Ok(())
    }

    pub(super) fn commit_documents(&self, tx: Transaction<'_>, changes: &[Delta]) -> Result<()> {
        let Some(root) = &self.documents else {
            return tx.commit();
        };
        if changes
            .iter()
            .any(|c| c.after.as_ref().is_some_and(|body| body.len() > 65536))
        {
            return Err(failure("入口文档不可超过 64 KiB，请拆分为补充文档"));
        }
        document_changes(&Default::default(), root, changes, || {
            tx.commit().map_err(|e| e.to_string())
        })
        .map_err(failure)
    }

    pub(crate) fn personal_memory(&self) -> Result<String> {
        let _guard = self.db();
        self.index_text("personal/MEMORY.md", "", 16384)
    }
}
