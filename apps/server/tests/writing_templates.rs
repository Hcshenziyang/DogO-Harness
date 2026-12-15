use dogo_skills::{Source, Stage, discover, workflow};
use std::{collections::BTreeMap, path::Path};
fn writing_template(name: &str) -> Option<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions/writing");
    if !root.join("extension.json").is_file() {
        return None;
    }
    Some(std::fs::read_to_string(root.join(name).join("SKILL.md")).unwrap())
}

#[test]
fn bundled_chapter_is_a_plan_with_parallel_reviews_and_separate_instructions() {
    let Some(source) = writing_template("novel-chapter") else {
        return;
    };
    let flow = workflow(&source.replace('\n', "\r\n")).unwrap().unwrap();
    let stages = flow.resolve(&[]).unwrap();
    assert_eq!(stages.len(), 8);
    let graph = Stage::graph(&stages).unwrap();
    assert_eq!(graph[6], graph[7]);
    assert!(graph[6].contains(&5));
    let body = |n| format!("# 标题\n{}。42 abc", "字".repeat(n));
    for (stage, min) in stages[2..6].iter().zip([1000, 2000, 3150, 3000]) {
        let check = stage.check.as_ref().unwrap().for_handoff();
        assert!(check.evaluate(&body(min), None).is_ok());
        assert!(check.evaluate(&body(min - 1), None).is_err());
    }
    assert!(
        stages[4]
            .check
            .as_ref()
            .unwrap()
            .evaluate(&body(3000), None)
            .is_ok()
    );
    let final_check = stages[5].check.as_ref().unwrap();
    assert!(final_check.evaluate(&body(3500), None).is_ok());
    assert!(final_check.evaluate(&body(3501), None).is_err());
    assert!(final_check.evaluate(&"字".repeat(3000), None).is_err());
    assert_eq!(final_check.review_revisions, 2);
    let sources = BTreeMap::from([(
        "chapter".to_owned(),
        Source {
            path: "SKILL.md".to_owned(),
            body: source,
        },
    )]);
    let instructions = discover(sources, "", |_| true)
        .remove("chapter")
        .unwrap()
        .body
        .unwrap();
    assert!(instructions.contains("核心助手负责最后核对"));
    assert!(!instructions.contains("dogo-workflow"));
}

#[test]
fn bundled_revision_preserves_two_independent_reviewers() {
    let Some(source) = writing_template("novel-revise") else {
        return;
    };
    let stages = workflow(&source).unwrap().unwrap().resolve(&[]).unwrap();
    assert_eq!(Stage::graph(&stages).unwrap(), [vec![], vec![0], vec![0]]);
    assert!(!stages[0].read_only);
    let check = stages[0].check.as_ref().unwrap();
    assert_eq!(check.path, "正文.md");
    assert!(
        check
            .evaluate(&format!("# 文档\n{}", "甲".repeat(3000)), None)
            .is_ok()
    );
    assert!(
        check
            .evaluate(&format!("# 文档\n{}", "甲".repeat(2999)), None)
            .is_err()
    );
    let input = format!("# 文档\n{}", "甲".repeat(3000));
    assert!(check.evaluate(&input, Some(&input)).is_err());
    assert_eq!(check.review_revisions, 2);
    for stage in &stages[1..] {
        assert!(stage.read_only && stage.temporary.as_ref().unwrap().independent_review);
    }
}
