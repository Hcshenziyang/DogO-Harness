//! 桌面端以 Markdown 为可编辑正文，SQLite 保留最近同步的内容和修订号。
//! 只在固定的数据根目录操作，拒绝目录跳转、符号链接和多重硬链接。
use super::SqliteStore;
use crate::workspace::{Delta, document_changes};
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
    pub fn mount_documents(self, path: &Path) -> Result<Self> {
        self.mount_markdown(path, true)
    }

    /// 基础指令与记忆共用根目录。仅启用指令时不扫描、补建或同步笔记。
    pub fn mount_markdown(mut self, path: &Path, memory: bool) -> Result<Self> {
        self.memory_documents = memory;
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
        for id in ids("SELECT id FROM agents WHERE deleted=0")? {
            // 单个文档损坏时保持其原样，使用对应助手时再报告错误，其他助手仍可正常启动。
            if self.agent(id).is_err() {
                eprintln!("助手 {id} 的记忆文档同步失败，请检查记忆目录");
            }
        }
        if !memory {
            return Ok(self);
        }
        for id in ids("SELECT id FROM projects")? {
            if self.notebook(id).is_err() {
                eprintln!("项目 {id} 的笔记同步失败，请检查记忆目录");
            }
        }
        if self
            .index_text(dogo_memory::PERSONAL_MEMORY, "", 16384)
            .is_err()
        {
            eprintln!("个人共享记忆同步失败，请检查记忆目录");
        }
        Ok(self)
    }

    pub fn document_root(&self) -> Option<crate::DocumentRoot> {
        self.documents
            .as_ref()
            .filter(|_| self.memory_documents)
            .cloned()
            .map(crate::DocumentRoot)
    }

    pub(super) fn index_text(&self, path: &str, cached: &str, limit: usize) -> Result<String> {
        dogo_memory::index_text(self.document_root().as_ref(), path, cached, limit).map_err(failure)
    }

    pub(super) fn sync_agent(&self, db: &Connection, id: i64) -> Result<()> {
        if self.documents.is_none() {
            return Ok(());
        }
        let (rules, memory): (String, String) = db.query_row(
            "SELECT instructions,memory FROM agents WHERE id=?1 AND deleted=0",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let root = self.documents.clone().map(crate::DocumentRoot);
        let new_rules =
            dogo_memory::index_text(root.as_ref(), &dogo_memory::instructions(id), &rules, 65536)
                .map_err(failure)?;
        if !self.memory_documents {
            if rules != new_rules {
                db.execute(
                    "UPDATE agents SET instructions=?1,revision=revision+1 WHERE id=?2",
                    params![new_rules, id],
                )?;
            }
            return Ok(());
        }
        let new_memory = self.index_text(&dogo_memory::agent_memory(id), &memory, 16384)?;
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
        let instructions;
        let changes = if self.memory_documents {
            changes
        } else {
            instructions = changes
                .iter()
                .filter(|change| change.path.ends_with("/INSTRUCTIONS.md"))
                .cloned()
                .collect::<Vec<_>>();
            instructions.as_slice()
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

    pub fn personal_memory(&self) -> Result<String> {
        let _guard = self.db();
        self.index_text(dogo_memory::PERSONAL_MEMORY, "", 16384)
    }
}
