use super::*;

#[test]
fn range_edits_require_a_complete_current_read_and_two_unique_anchors() {
    let base = std::env::temp_dir().join(format!("dogo-range-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&base).unwrap();
    let dir = base.canonicalize().unwrap();
    let root = dir.to_str().unwrap();
    let run = RunCancellation::default();
    let files = FileAccess::default();
    let source = "前文\n雨停了。\n重复\n重复\n她走出门。\n后文\n";
    let write = |text| std::fs::write(base.join("draft"), text).unwrap();
    let replace = |start, end, new| files.edit(root, "draft", start, Some(end), new, &run);
    write(source);
    files.read_file(root, "draft", Some(2), Some(5)).unwrap();
    assert!(replace("雨停", "出门。", "局部").is_err());
    files.read_file(root, "draft", None, None).unwrap();
    for (start, end) in [
        ("重复", "出门。"),
        ("雨停", "重复"),
        ("雨停", "无此句"),
        ("出门。", "雨停"),
        ("雨停", "停了"),
        ("雨停", ""),
        ("", "出门。"),
    ] {
        assert!(replace(start, end, "局部").is_err());
    }
    assert!(replace("雨停", "了。", "雨停了。").is_err());
    assert_eq!(read(root, "draft").unwrap(), source);
    write("前文\n雨停了。\n人工修订\n她走出门。\n后文\n");
    assert!(replace("雨停", "出门。", "局部").is_err());
    assert!(read(root, "draft").unwrap().contains("人工修订"));
    files.read_file(root, "draft", None, None).unwrap();
    let change = replace("雨停", "出门。", "局部\n修订").unwrap();
    assert_eq!(change.first_line, 2);
    assert_eq!(read(root, "draft").unwrap(), "前文\n局部\n修订\n后文\n");
    std::fs::remove_file(base.join("draft")).unwrap();
    std::fs::remove_dir(base).unwrap();
}

#[test]
fn editing_checks_versions_and_search_stays_in_project() {
    let base = std::env::temp_dir().join(format!("dogo-files-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&base).unwrap();
    let path = base.canonicalize().unwrap();
    let root = path.to_str().unwrap();
    let run = RunCancellation::default();
    let first = FileAccess::default();
    let second = FileAccess::default();
    let write = |content: &str| std::fs::write(base.join("sample"), content).unwrap();
    write("# 标题\n正文一\n正文二");
    first.read_file(root, "sample", Some(1), Some(1)).unwrap();
    assert!(!first.inspected(root, "sample"));
    first.read_file(root, "sample", None, None).unwrap();
    first.read_file(root, "sample", Some(2), Some(2)).unwrap();
    assert!(first.inspected(root, "sample"));
    assert!(!second.inspected(root, "sample"));
    write("old");
    assert!(!first.inspected(root, "sample"));
    assert!(first.write(root, "sample", "blind", &run).is_err());
    first.read_file(root, "sample", None, None).unwrap();
    second.read_file(root, "sample", None, None).unwrap();
    first
        .edit(root, "sample", "old", None, "new", &run)
        .unwrap();
    assert!(second.write(root, "sample", "collision", &run).is_err());
    write("manual");
    assert!(first.write(root, "sample", "stale", &run).is_err());
    assert_eq!(read(root, "sample").unwrap(), "manual");
    write("aaa");
    first.read_file(root, "sample", None, None).unwrap();
    assert!(first.edit(root, "sample", "aa", None, "x", &run).is_err());
    write(&"long\n".repeat(16000));
    let limited = search(root, "sample", "long", false, &run).unwrap();
    assert_eq!(limited["matches"].as_array().unwrap().len(), 50);
    assert_eq!(limited["truncated"], true);
    assert!(first.read_file(root, "sample", None, None).is_err());
    first.read_file(root, "sample", Some(12), Some(13)).unwrap();
    assert!(first.write(root, "sample", "short", &run).is_err());
    assert_eq!(std::fs::metadata(base.join("sample")).unwrap().len(), 80000);
    write("a\0binary");
    assert!(first.read_file(root, "sample", None, None).is_err());
    write("first\n第二排\n");
    std::fs::write(base.join(".secret"), "第二排").unwrap();
    std::fs::create_dir(base.join("vendor")).unwrap();
    std::fs::write(base.join("vendor/example"), "第二排").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(base.join("sample"), base.join("alias")).unwrap();
    let found = search(root, "", "第二排", false, &run).unwrap();
    assert_eq!(
        found["matches"],
        serde_json::json!([{"path":"sample","line":2,"text":"第二排"}])
    );
    assert!(search(root, "..", "", true, &run).is_err());
    assert_eq!(
        search(root, "sample", "第二排", false, &run).unwrap(),
        found
    );
    assert_eq!(
        search(root, "sample", "sam", true, &run).unwrap()["matches"],
        serde_json::json!([{"path":"sample"}])
    );
    for path in [
        ".secret",
        "alias",
        "../sample",
        "/sample",
        "vendor",
        "vendor/example",
    ] {
        assert!(search(root, path, "第二排", false, &run).is_err());
        assert!(search(root, path, "", true, &run).is_err());
    }
    assert_eq!(
        search(root, "", "", true, &run).unwrap()["matches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn relocate_new_directories_and_remove_checked_text() {
    let base = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&base).unwrap();
    let root = base.to_str().unwrap();
    let files = FileAccess::default();
    let cancel = RunCancellation::default();
    files
        .write(root, "dir/new/file", "original", &cancel)
        .unwrap();
    assert!(
        FileAccess::default()
            .relocate(root, "dir/new/file", None, &cancel)
            .is_err()
    );
    assert!(
        files
            .relocate(root, "dir/new/file", Some("../outside"), &cancel)
            .is_err()
    );
    files
        .relocate(root, "dir/new/file", Some("a/b/moved"), &cancel)
        .unwrap();
    assert!(!base.join("dir/new/file").exists());
    assert_eq!(read(root, "a/b/moved").unwrap(), "original");
    files.write(root, "existing", "user", &cancel).unwrap();
    assert!(
        files
            .relocate(root, "a/b/moved", Some("existing"), &cancel)
            .is_err()
    );
    std::fs::write(base.join("a/b/moved"), "external").unwrap();
    assert!(files.relocate(root, "a/b/moved", None, &cancel).is_err());
    files.read_file(root, "a/b/moved", None, None).unwrap();
    files.relocate(root, "a/b/moved", None, &cancel).unwrap();
    assert!(!base.join("a/b/moved").exists());
    assert_eq!(read(root, "existing").unwrap(), "user");
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn cancelled_write_preserves_original_and_discards_staged_file() {
    let path = std::env::temp_dir().join(format!("dogo-cancelled-write-{}", std::process::id()));
    std::fs::create_dir(&path).unwrap();
    let root = path.canonicalize().unwrap();
    let root = root.to_str().unwrap();
    let cancel = RunCancellation::default();
    let files = FileAccess::default();
    files.write(root, "note", "original", &cancel).unwrap();
    cancel.cancel();
    assert_eq!(
        files
            .write(root, "note", "changed", &cancel)
            .unwrap_err()
            .kind(),
        ErrorKind::Interrupted
    );
    assert_eq!(read(root, "note").unwrap(), "original");
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    std::fs::remove_file(path.join("note")).unwrap();
    std::fs::remove_dir(path).unwrap();
}

#[test]
fn journal_failure_rolls_back_direct_writes_and_moves() {
    let scratch = std::env::temp_dir().join(format!("dogo-journal-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&scratch).unwrap();
    let base = scratch.canonicalize().unwrap();
    let root = base.to_str().unwrap();
    let cancel = RunCancellation::default();
    std::fs::write(base.join("original.md"), "原文").unwrap();
    let access = FileAccess::tracked(|changes| match changes {
        ChangeSet::Direct(delta) => {
            assert_eq!(delta.before.as_deref(), Some("原文"));
            Err("journal write".into())
        }
        ChangeSet::Batch(changes) => {
            assert_eq!(changes.len(), 2);
            Err("journal move".into())
        }
    });
    access.read_file(root, "original.md", None, None).unwrap();
    let write = access.write(root, "original.md", "修改", &cancel);
    let error = write.unwrap_err().downcast::<JournalError>().unwrap();
    assert!(error.to_string().contains("已撤回"));
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "journal write"
    );
    assert_eq!(read(root, "original.md").unwrap(), "原文");
    let moved = access.relocate(root, "original.md", Some("new/copy.md"), &cancel);
    let error = moved.unwrap_err().downcast::<JournalError>().unwrap();
    assert!(error.to_string().contains("journal move"));
    assert!(access.inspected(root, "original.md"));
    assert!(!base.join("new").exists());
    assert_eq!(read(root, "original.md").unwrap(), "原文");
    std::fs::remove_dir_all(&scratch).unwrap();
}
