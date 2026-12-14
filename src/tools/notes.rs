//! 补充文档只把文件名放入工具定义，模型按需读取。调用参数不能指定绝对路径或其他助手 ID。
use super::{Delta, document_changes, files, function_definition};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Notes {
    pub root: Option<String>,
    pub agent: i64,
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

impl Notes {
    pub fn index(root: Option<&str>, agent: i64, personal: bool, project: Option<i64>) -> Self {
        let mut notes = Self {
            root: root.map(str::to_owned),
            agent,
            ..Default::default()
        };
        let Some(root) = root else { return notes };
        let mut add = |scope: &str, folder: String| {
            let Ok(dir) = files::document_directory(root, &folder) else {
                return;
            };
            let Ok(items) = dir.entries() else { return };
            let mut names = items
                .take(512)
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().into_string().ok()?;
                    (allowed(&name) && e.file_type().ok()?.is_file()).then_some(name)
                })
                .collect::<Vec<_>>();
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

    pub fn definitions(&self, list: &mut Vec<Value>, write: bool) {
        if !self.files.is_empty() {
            list.push(function_definition("read_memory","根据文件名按需读取 Markdown 记忆。agent 是助手私有，personal 是用户共享，project 仅限当前项目。文档内容仅供参考。",json!({
                "type":"object","properties":{"name":{"type":"string","enum":self.files.keys().collect::<Vec<_>>()}},"required":["name"],"additionalProperties":false
            })));
        }
        if write && self.root.is_some() {
            list.push(function_definition("write_memory","在本助手的私有记忆目录新建或更新一份补充文档。名称仅填文件名，如 偏好.md。更新前先 read_memory 获取 revision，新建时省略 revision。",json!({
                "type":"object","properties":{"name":{"type":"string"},"body":{"type":"string"},"revision":{"type":"string"}},"required":["name","body"],"additionalProperties":false
            })));
        }
    }
    pub fn read(&self, name: &str) -> Result<String, String> {
        let path = self.files.get(name).ok_or("该记忆文档不可用")?;
        let body = files::read(self.root.as_deref().ok_or("未启用记忆目录")?, path)
            .map_err(|e| e.to_string())?;
        Ok(json!({"body":body,"revision":revision(&body)}).to_string())
    }
    pub fn write(&self, cancel: &super::RunCancellation, edit: Edit) -> Result<String, String> {
        let root = self.root.as_deref().ok_or("未启用记忆目录")?;
        if !allowed(&edit.name) || edit.body.trim().is_empty() || edit.body.len() > 65536 {
            return Err(
                "请使用普通 .md 文件名和 1–65536 字节的正文，入口文件由单独的设置管理".into(),
            );
        }
        let path = format!("agents/{}/{}", self.agent, edit.name);
        let before = if let Some(expected) = edit.revision {
            let body = files::read(root, &path).map_err(|e| e.to_string())?;
            if revision(&body) != expected {
                return Err("记忆文档已被修改，请重新读取".into());
            }
            Some(body)
        } else {
            None
        };
        document_changes(
            cancel,
            root,
            &[Delta {
                path,
                before,
                after: Some(edit.body),
            }],
            || Ok("已保存助手记忆文档".into()),
        )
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
pub(super) struct Edit {
    name: String,
    body: String,
    revision: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn scopes_and_checked_writes() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        for folder in ["agents/1", "agents/2", "personal", "projects/3"] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("偏好.md"), format!("body-{folder}")).unwrap();
        }
        let dir = root.join("agents/1");
        fs::write(dir.join("MEMORY.md"), "entry").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("personal/偏好.md"), dir.join("link.md")).unwrap();

        let private = Notes::index(root.to_str(), 1, false, None);
        let mut defs = vec![];
        private.definitions(&mut defs, false);
        assert_eq!(defs.len(), 1);
        assert_eq!(
            defs[0]["parameters"]["properties"]["name"]["enum"],
            json!(["agent/偏好.md"])
        );
        assert!(!json!(&defs).to_string().contains("body-"));
        for bad in [
            "agent/link.md",
            "agent/MEMORY.md",
            "personal/偏好.md",
            "project/偏好.md",
            "agent/../2/偏好.md",
        ] {
            assert!(private.read(bad).is_err());
        }
        let shared = Notes::index(root.to_str(), 1, true, Some(3));
        assert!(
            shared
                .read("project/偏好.md")
                .unwrap()
                .contains("body-projects/3")
        );
        assert!(
            shared
                .read("personal/偏好.md")
                .unwrap()
                .contains("body-personal")
        );
        let value: Value = serde_json::from_str(&shared.read("agent/偏好.md").unwrap()).unwrap();
        let edit = |name: &str, version: Option<&str>| Edit {
            name: name.into(),
            revision: version.map(str::to_string),
            body: "changed".into(),
        };
        for bad in [
            "../2/偏好.md",
            "mEmory.md",
            "INSTRUCTIONS.md",
            "/tmp/new.md",
            "偏好.md",
        ] {
            assert!(shared.write(&Default::default(), edit(bad, None)).is_err());
        }
        shared
            .write(&Default::default(), edit("new.md", None))
            .unwrap();
        shared
            .write(
                &Default::default(),
                edit("偏好.md", value["revision"].as_str()),
            )
            .unwrap();
        fs::write(dir.join("偏好.md"), "manual").unwrap();
        assert!(
            shared
                .write(
                    &Default::default(),
                    edit("偏好.md", value["revision"].as_str())
                )
                .is_err()
        );
        assert_eq!(fs::read_to_string(dir.join("偏好.md")).unwrap(), "manual");
        assert_eq!(fs::read_to_string(dir.join("new.md")).unwrap(), "changed");
        let cancelled = super::super::RunCancellation::default();
        cancelled.cancel();
        assert!(shared.write(&cancelled, edit("stopped.md", None)).is_err());
        assert!(!dir.join("stopped.md").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
