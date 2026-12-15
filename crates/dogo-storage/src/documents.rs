//! 将记忆库的相对路径映射到已挂载的文档目录。磁盘操作和普通工作区共用安全写入原语。
use crate::{
    cancellation::RunCancellation,
    workspace::{self, Delta, document_changes},
};
use dogo_memory::Documents;
use std::io;

pub struct DocumentRoot(pub(crate) String);

impl Documents for DocumentRoot {
    type Cancellation = RunCancellation;
    fn read(&self, path: &str) -> io::Result<String> {
        workspace::read(&self.0, path)
    }
    fn names(&self, folder: &str, limit: usize) -> io::Result<Vec<String>> {
        let dir = workspace::document_directory(&self.0, folder)?;
        Ok(dir
            .entries()?
            .take(limit)
            .flatten()
            .filter_map(|entry| {
                if !entry.file_type().ok()?.is_file() {
                    return None;
                }
                entry.file_name().into_string().ok()
            })
            .collect())
    }
    fn replace(
        &self,
        cancel: &RunCancellation,
        path: String,
        before: Option<String>,
        after: String,
    ) -> Result<(), String> {
        document_changes(
            cancel,
            &self.0,
            &[Delta {
                path,
                before,
                after: Some(after),
            }],
            || Ok(()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_memory::{Edit, Notes};
    use serde_json::Value;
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

        let private = Notes::index(
            Some(DocumentRoot(root.to_str().unwrap().into())),
            1,
            false,
            None,
        );
        assert_eq!(
            private.names().map(String::as_str).collect::<Vec<_>>(),
            ["agent/偏好.md"]
        );
        for bad in [
            "agent/link.md",
            "agent/MEMORY.md",
            "personal/偏好.md",
            "project/偏好.md",
            "agent/../2/偏好.md",
        ] {
            assert!(private.read(bad).is_err());
        }
        let shared = Notes::index(
            Some(DocumentRoot(root.to_str().unwrap().into())),
            1,
            true,
            Some(3),
        );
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
        let cancelled = RunCancellation::default();
        cancelled.cancel();
        assert!(shared.write(&cancelled, edit("stopped.md", None)).is_err());
        assert!(!dir.join("stopped.md").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
