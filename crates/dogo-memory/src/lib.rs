//! 补充文档只把文件名放入工具定义，模型按需读取。调用参数不能指定绝对路径或其他助手 ID。
#[cfg(feature = "model")]
pub mod model;

use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::io;

pub const MEMORY_LIMIT: usize = 4000;
pub const PERSONAL_MEMORY: &str = "personal/MEMORY.md";
pub fn agent_memory(id: i64) -> String {
    format!("agents/{id}/MEMORY.md")
}
pub fn instructions(id: i64) -> String {
    format!("agents/{id}/INSTRUCTIONS.md")
}
pub fn project_notes(id: i64) -> String {
    format!("projects/{id}/NOTES.md")
}

/// 所有路径相对已授权的记忆根目录。宿主必须隔离链接，按旧内容原子比较后写入。
/// before 为 None 表示只允许新建，不能覆盖另一位编辑者刚创建的文档。
pub trait Documents {
    type Cancellation: Default;
    fn read(&self, path: &str) -> io::Result<String>;
    fn names(&self, folder: &str, limit: usize) -> io::Result<Vec<String>>;
    fn replace(
        &self,
        cancel: &Self::Cancellation,
        path: String,
        before: Option<String>,
        after: String,
    ) -> Result<(), String>;
}

/// 入口文本以磁盘为准。只有文件确实缺失才从缓存补建，读取错误不触发写回。
pub fn index_text(
    root: Option<&impl Documents>,
    path: &str,
    cached: &str,
    limit: usize,
) -> Result<String, String> {
    let Some(root) = root else {
        return Ok(cached.into());
    };
    match root.read(path) {
        Ok(text) if text.len() <= limit => Ok(text),
        Ok(_) => Err(format!("{path} 超过 {limit} 字节")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            root.replace(&Default::default(), path.into(), None, cached.into())?;
            Ok(cached.into())
        }
        Err(e) => Err(format!("{path} 无法读取：{e}")),
    }
}

pub struct Notes<D> {
    root: Option<D>,
    agent: i64,
    files: BTreeMap<String, String>,
}

fn allowed(name: &str) -> bool {
    name.ends_with(".md")
        && name.len() <= 160
        && !name.starts_with('.')
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && !["memory.md", "instructions.md", "notes.md"]
            .contains(&name.to_ascii_lowercase().as_str())
}

impl<D: Documents> Notes<D> {
    pub fn enabled(&self) -> bool {
        self.root.is_some()
    }
    pub fn index(root: Option<D>, agent: i64, personal: bool, project: Option<i64>) -> Self {
        let mut notes = Self {
            root,
            agent,
            files: BTreeMap::new(),
        };
        let Some(root) = notes.root.as_ref() else {
            return notes;
        };
        let mut add = |scope: &str, folder: String| {
            let Ok(mut names) = root.names(&folder, 512) else {
                return;
            };
            names.retain(|name| allowed(name));
            names.sort();
            for name in names.into_iter().take(64) {
                notes
                    .files
                    .insert(format!("{scope}/{name}"), format!("{folder}/{name}"));
            }
        };
        add("agent", format!("agents/{agent}"));
        if personal {
            add("personal", "personal".into())
        }
        if let Some(id) = project {
            add("project", format!("projects/{id}"))
        }
        notes
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.files.keys()
    }

    pub fn read(&self, name: &str) -> Result<String, String> {
        let path = self.files.get(name).ok_or("该记忆文档不可用")?;
        let body = self
            .root
            .as_ref()
            .ok_or("未启用记忆目录")?
            .read(path)
            .map_err(|e| e.to_string())?;
        Ok(json!({"body":body,"revision":revision(&body)}).to_string())
    }
    pub fn write(&self, cancel: &D::Cancellation, edit: Edit) -> Result<String, String> {
        let root = self.root.as_ref().ok_or("未启用记忆目录")?;
        if !allowed(&edit.name) || edit.body.trim().is_empty() || edit.body.len() > 65536 {
            return Err(
                "请使用普通 .md 文件名和 1–65536 字节的正文，入口文件由单独的设置管理".into(),
            );
        }
        let path = format!("agents/{}/{}", self.agent, edit.name);
        let before = if let Some(expected) = edit.revision {
            let body = root.read(&path).map_err(|e| e.to_string())?;
            if revision(&body) != expected {
                return Err("记忆文档已被修改，请重新读取".into());
            }
            Some(body)
        } else {
            None
        };
        root.replace(cancel, path, before, edit.body)?;
        Ok("已保存助手记忆文档".into())
    }
}
fn revision(body: &str) -> String {
    format!(
        "{:?}",
        ring::digest::digest(&ring::digest::SHA256, body.as_bytes())
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub name: String,
    pub body: String,
    pub revision: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_supplemental_markdown_can_be_addressed() {
        for invalid in [
            "",
            ".hidden.md",
            "a/b.md",
            "../prefs.md",
            "x.txt",
            "Memory.md",
            "NOTES.md",
            "instructions.md",
            "a:b.md",
        ] {
            assert!(!allowed(invalid), "{invalid:?}");
        }
        assert!(allowed("术语表.md"));
    }
}
