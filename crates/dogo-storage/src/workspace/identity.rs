//! 同一轮冲突检查使用实际文件身份。索引不能用于授权、替换路径或跨批次复用。
use super::*;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub struct PathId(u64, u64, PathBuf);

pub struct PathIndex<'a> {
    root: &'a str,
    insensitive: fn(&Dir) -> bool,
    paths: BTreeMap<PathBuf, Option<PathId>>,
}

impl<'a> PathIndex<'a> {
    pub fn new(root: &'a str, insensitive: fn(&Dir) -> bool) -> Self {
        Self {
            root,
            insensitive,
            paths: BTreeMap::new(),
        }
    }

    pub fn id(&mut self, path: &Path) -> Option<PathId> {
        if let Some(id) = self.paths.get(path) {
            return id.clone();
        }
        let id = self.identify(path).ok();
        self.paths.insert(path.to_owned(), id.clone());
        id
    }

    pub fn overlaps(&mut self, left: &Path, right: &Path) -> bool {
        left == right
            || self
                .id(left)
                .zip(self.id(right))
                .is_none_or(|(a, b)| a == b)
    }

    fn identify(&self, path: &Path) -> io::Result<PathId> {
        let path = path.strip_prefix(".").unwrap_or(path);
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(io::Error::other("路径超出项目的工作目录"));
        }
        let mut dir = open_root(Path::new(self.root))?;
        let mut parts = path.components();
        while let Some(part) = parts.next() {
            let name = part.as_os_str();
            match dir.symlink_metadata(name) {
                Ok(meta) if meta.is_dir() => dir = dir.open_dir_nofollow(name)?,
                Ok(meta)
                    if meta.is_file()
                        && meta.nlink() == 1
                        && parts.as_path().as_os_str().is_empty() =>
                {
                    return Ok(PathId(meta.dev(), meta.ino(), PathBuf::new()));
                }
                Ok(_) => return Err(io::Error::other("无法识别文件或目录")),
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    // 未创建的部分没有 inode。只按最近已有目录的规则比较，不写入探测文件。
                    let meta = dir.dir_metadata()?;
                    let mut tail = PathBuf::from(name);
                    tail.extend(parts);
                    if (self.insensitive)(&dir) {
                        tail = tail.to_string_lossy().to_lowercase().into();
                    }
                    return Ok(PathId(meta.dev(), meta.ino(), tail));
                }
                Err(e) => return Err(e),
            }
        }
        let meta = dir.dir_metadata()?;
        Ok(PathId(meta.dev(), meta.ino(), PathBuf::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_uses_real_files_and_only_folds_missing_names_on_insensitive_volumes() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        let file = root.join("Sample");
        std::fs::write(&file, "one\ntwo").unwrap();
        let same = root.join("sample").exists();
        if !same {
            std::fs::write(root.join("sample"), "one\ntwo").unwrap();
        }
        let mut exact = PathIndex::new(root.to_str().unwrap(), |_| false);
        let mut folded = PathIndex::new(root.to_str().unwrap(), |_| true);
        for paths in [&mut exact, &mut folded] {
            assert!(paths.overlaps(Path::new("Sample"), Path::new("./Sample")));
            assert_eq!(
                paths.overlaps(Path::new("Sample"), Path::new("sample")),
                same
            );
            for invalid in ["../file", "/absolute", "missing/../file", "Sample/file"] {
                assert!(paths.id(Path::new(invalid)).is_none(), "{invalid}");
            }
            #[cfg(unix)]
            {
                let link = root.join("link");
                std::os::unix::fs::symlink(&root, &link).unwrap();
                assert!(paths.id(Path::new("link")).is_none());
                assert!(paths.id(Path::new("link/Sample")).is_none());
                std::fs::remove_file(link).unwrap();
            }
        }
        let (a, b) = (Path::new("Sub/Note"), Path::new("sub/note"));
        assert!(!exact.overlaps(a, b));
        assert!(folded.overlaps(a, b));
        assert!(!root.join("Sub").exists());
        // 文件身份只用于拒绝冲突，不把截取片段或另一拼写的读取当成整文件替换许可。
        let base = root.to_str().unwrap();
        let files = FileAccess::default();
        let cancel = RunCancellation::default();
        files.read_file(base, "./Sample", Some(1), Some(1)).unwrap();
        assert!(files.write(base, "Sample", "wrong", &cancel).is_err());
        files.read_file(base, "Sample", None, None).unwrap();
        assert!(files.write(base, "sample", "wrong", &cancel).is_err());
        assert_eq!(read(base, "Sample").unwrap(), "one\ntwo");
        assert_eq!(normalized_file("././sub//./Note").unwrap(), "sub/Note");
        for invalid in [
            "",
            "..",
            ".",
            "./",
            "../file",
            "/file",
            "sub/../file",
            "file/.",
            "file/",
        ] {
            assert!(normalized_file(invalid).is_err(), "{invalid}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
