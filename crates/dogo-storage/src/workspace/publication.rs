//! 向真实工作目录发布已经准备好的变更，失败时按逆序撤销已应用的部分。
//! 所有来源共享最后一次内容核对、写入锁、取消边界和提交回调。
use super::*;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Delta {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Default)]
struct NewParents(Vec<(Dir, std::ffi::OsString)>);
impl NewParents {
    fn ensure(&mut self, root: &str, path: &Path) -> io::Result<()> {
        let mut dir = open_root(Path::new(root))?;
        for segment in path.parent().unwrap().components() {
            let Component::Normal(name) = segment else {
                return Err(io::Error::other("非法上级路径"));
            };
            dir = match dir.open_dir_nofollow(name) {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    dir.create_dir(name)?;
                    self.0.push((dir.try_clone()?, name.to_owned()));
                    dir.open_dir_nofollow(name)?
                }
                other => other?,
            }
        }
        Ok(())
    }
}
impl Drop for NewParents {
    fn drop(&mut self) {
        for (dir, name) in self.0.drain(..).rev() {
            let _ = dir.remove_dir(name);
        }
    }
}

/// Verify the whole write set first. The last callback commits the audit and
/// conversation together. On failure, undo only files still at our own version.
pub fn apply_changes<T>(
    root: &str,
    changes: &[Delta],
    cancel: &RunCancellation,
    authorize: impl Fn() -> Result<(), String>,
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    apply_workspaces(
        &changes.iter().map(|d| (root, d)).collect::<Vec<_>>(),
        cancel,
        authorize,
        finish,
    )
}

pub fn apply_workspaces<T>(
    changes: &[(&str, &Delta)],
    cancel: &RunCancellation,
    authorize: impl Fn() -> Result<(), String>,
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    authorize()?;
    let _guard = WRITES.lock().unwrap();
    publish_checked(changes, cancel, authorize, finish)
}

// 文档存储另有事务锁。独立的文档写锁可避免和项目写回的授权检查反向加锁。
pub fn document_changes<T>(
    cancel: &RunCancellation,
    root: &str,
    changes: &[Delta],
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    static DOCUMENTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = DOCUMENTS.lock().unwrap();
    let items = changes.iter().map(|d| (root, d)).collect::<Vec<_>>();
    publish_checked(&items, cancel, || Ok(()), finish)
}

fn publish_checked<T>(
    changes: &[(&str, &Delta)],
    cancel: &RunCancellation,
    authorize: impl Fn() -> Result<(), String>,
    finish: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let mut unique = BTreeSet::new();
    let mut created = NewParents::default();
    let mut targets = Vec::new();
    for &(root, change) in changes {
        if change.before == change.after {
            continue;
        }
        checked(cancel).map_err(|e| e.to_string())?;
        let path = Path::new(&change.path);
        if !unique.insert(Path::new(root).join(path))
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
            || change
                .after
                .as_ref()
                .is_some_and(|s| s.len() > MAX_SOURCE || s.contains('\0'))
        {
            return Err("文件路径重复、无效或内容超限".into());
        }
        if change.before.is_none() {
            created.ensure(root, path).map_err(|e| e.to_string())?;
        }
        let prepare = || -> io::Result<Target> {
            let (dir, name) = parent(root, &change.path)?;
            let mode = if change.before.is_some() {
                Some(open_regular(&dir, name, true)?.1.permissions())
            } else {
                None
            };
            let target = Target {
                dir,
                name: name.to_owned(),
                change,
                mode,
            };
            target.verify(change.before.as_deref())?;
            Ok(target)
        };
        targets.push(
            prepare().map_err(|e| format!("合并中止，原目录未修改 · {} · {e}", change.path))?,
        );
    }
    let staged = targets
        .iter()
        .map(|t| {
            t.change
                .after
                .as_deref()
                .map(|body| t.stage(body))
                .transpose()
        })
        .collect::<io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    authorize()?;
    let mut outcome = None;
    cancel
        .commit_write(|| {
            let rollback = |count: usize, cause: String| {
                let mut failed = Vec::new();
                for t in targets[..count].iter().rev() {
                    if t.rollback().is_err() {
                        failed.push(t.change.path.as_str())
                    }
                }
                io::Error::other(if failed.is_empty() {
                    format!("合并中止，已撤回本批写入 · {cause}")
                } else {
                    format!(
                        "合并中止，以下文件需人工复核：{} · {cause}",
                        failed.join("、")
                    )
                })
            };
            for (index, (target, file)) in targets.iter().zip(staged).enumerate() {
                let write =
                    target
                        .verify(target.change.before.as_deref())
                        .and_then(|_| match file {
                            Some(file) => file.replace(&target.name),
                            None => target.dir.remove_file(&target.name),
                        });
                if let Err(e) = write {
                    return Err(rollback(index, format!("{} · {e}", target.change.path)));
                }
            }
            outcome = Some(finish().map_err(|e| rollback(targets.len(), e))?);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    created.0.clear();
    outcome.ok_or_else(|| "提交未完成".to_owned())
}

struct Target<'a> {
    dir: Dir,
    name: std::ffi::OsString,
    change: &'a Delta,
    mode: Option<cap_std::fs::Permissions>,
}

impl Target<'_> {
    fn verify(&self, expected: Option<&str>) -> io::Result<()> {
        match expected {
            Some(value) if text(&self.dir, &self.name, MAX_SOURCE)? == value => Ok(()),
            None if self
                .dir
                .symlink_metadata(&self.name)
                .is_err_and(|e| e.kind() == ErrorKind::NotFound) =>
            {
                Ok(())
            }
            _ => Err(io::Error::other(
                "原文件已变化或目标已存在，请先核对外部修改",
            )),
        }
    }

    fn stage(&self, body: &str) -> io::Result<TempFile<'_>> {
        let mut file = TempFile::new(&self.dir)?;
        if let Some(mode) = &self.mode {
            #[cfg(unix)]
            {
                use cap_std::fs::{Permissions, PermissionsExt};
                file.as_file()
                    .set_permissions(Permissions::from_mode(mode.mode() & 0o777))?;
            }
            #[cfg(not(unix))]
            file.as_file().set_permissions(mode.clone())?;
        }
        file.write_all(body.as_bytes())?;
        Ok(file)
    }

    fn rollback(&self) -> io::Result<()> {
        self.verify(self.change.after.as_deref())?;
        match &self.change.before {
            Some(body) => self.stage(body)?.replace(&self.name),
            None => self.dir.remove_file(&self.name),
        }
    }
}
