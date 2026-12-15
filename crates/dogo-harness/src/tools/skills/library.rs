//! Skill 来源与扫描上限。目录的选择、同名覆盖顺序和超时策略由这里统一决定。
use crate::cancellation::RunCancellation;
use crate::workspace;
use dogo_skills::{Index, Library as SkillLibrary, MAX_SKILLS, Source, valid};
use std::{sync::mpsc, time::Duration};

// 仅桌面私有管道允许管理全局技能。目录由宿主指定，模型和请求均不能传入根路径。
#[derive(Clone)]
pub struct Library {
    root: String,
    bases: &'static [&'static str],
}
impl Library {
    pub fn project(root: String) -> Self {
        Self {
            root,
            bases: &[".agents/skills", ".skills"],
        }
    }

    pub(in crate::tools) fn global(root: String) -> Self {
        Self {
            root,
            bases: &["skills"],
        }
    }
}

impl SkillLibrary for Library {
    fn new_path(&self, name: &str) -> String {
        format!("{}/{name}/SKILL.md", self.bases[0])
    }

    fn commit(
        &self,
        path: String,
        before: Option<String>,
        after: Option<String>,
    ) -> Result<(), String> {
        workspace::apply_changes(
            &self.root,
            &[workspace::Delta {
                path,
                before,
                after,
            }],
            &RunCancellation::default(),
            || Ok(()),
            || Ok(()),
        )
    }
    fn scan(&self) -> Result<Index, String> {
        let library = self.clone();
        let read = move || library.read_sources().map_err(|e| e.to_string());
        if self.bases == ["skills"] {
            // 全局目录与数据库同处应用数据目录，不应消耗项目扫描的配额。
            return read();
        }
        project_scan(Duration::from_secs(2), read)
    }
}
impl Library {
    /// 同名时优先使用第一个可读来源。索引、版本校验和指令共用同一次读取的正文。
    fn read_sources(&self) -> std::io::Result<Index> {
        let mut index = Index::new();
        for base in self.bases {
            for name in workspace::subdirectories(&self.root, base, 256)? {
                if index.len() >= MAX_SKILLS {
                    return Ok(index);
                }
                if !valid(&name) || index.contains_key(&name) {
                    continue;
                }
                let path = format!("{base}/{name}/SKILL.md");
                if let Ok(body) = workspace::read(&self.root, &path) {
                    index.insert(name, Source { path, body });
                }
            }
        }
        Ok(index)
    }
}

// 系统授权弹窗或离线卷可能让 openat 长时间不返回。不能让只读扫描占住串行
// stdio 管道，也不能在退出时等待这个系统调用。超时后丢弃结果，线程结束才归还配额。
fn project_scan<T: Send + 'static>(
    timeout: Duration,
    read: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    let slot = SLOTS
        .try_acquire()
        .map_err(|_| "项目技能扫描繁忙，请稍后刷新")?;
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("skill-scan".into())
        .spawn(move || {
            let _slot = slot;
            let _ = tx.send(read());
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(timeout).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => "项目技能读取超时，请检查目录访问权限后刷新",
        mpsc::RecvTimeoutError::Disconnected => "项目技能扫描意外结束",
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_sources_keep_the_path_and_text_from_the_same_directory() {
        let scratch = std::env::temp_dir().join(format!("dogo-sources-{}", uuid::Uuid::new_v4()));
        for (area, label) in [(".agents/skills", "首选"), (".skills", "备用")] {
            let dir = scratch.join(area).join("notes");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), format!("# {label}")).unwrap();
        }
        let root = scratch.canonicalize().unwrap();
        let library = Library::project(root.to_str().unwrap().to_owned());
        let index = library.scan().unwrap();
        assert_eq!(index.len(), 1);
        assert_eq!(index["notes"].path, ".agents/skills/notes/SKILL.md");
        assert_eq!(index["notes"].description(), "首选");
        std::fs::remove_file(root.join(&index["notes"].path)).unwrap();
        assert_eq!(index["notes"].body, "# 首选");
        assert_eq!(library.scan().unwrap()["notes"].description(), "备用");
        std::fs::remove_dir_all(scratch).unwrap();
    }
    #[test]
    fn blocked_project_does_not_hold_the_next_scan() {
        let (release, waiting) = mpsc::channel::<()>();
        let failed = project_scan(Duration::from_millis(20), move || {
            let _ = waiting.recv();
            Ok(())
        });
        assert!(failed.unwrap_err().contains("超时"));
        assert_eq!(project_scan(Duration::from_secs(2), || Ok(42)).unwrap(), 42);
        drop(release);
    }
}
