use super::*;
use serde_json::from_value;

fn check(rule: Value) -> OutputCheck {
    from_value(json!({"path":"sub/result","validators":[rule]})).unwrap()
}

#[test]
fn file_change_is_compared_to_the_step_input_only_on_request() {
    let changed = check(json!({"kind":"file_changed"}));
    assert!(changed.evaluate("a", Some("a")).is_err());
    assert!(changed.evaluate("b", Some("a")).is_ok());
    assert!(changed.evaluate("a", None).is_ok());
    assert!(
        check(json!({"kind":"file_exists"}))
            .evaluate("a", Some("a"))
            .is_ok()
    );
}

#[test]
fn file_and_structure_checks_are_independent() {
    assert!(
        check(json!({"kind":"file_exists"}))
            .evaluate("", None)
            .is_ok()
    );
    let default: OutputCheck = from_value(json!({"path":"result"})).unwrap();
    assert!(default.evaluate(" \n", None).is_err());
    let json = check(json!({"kind":"json_object","keys":["name","id"]}));
    assert!(json.evaluate(r#"{"name":"A","id":42}"#, None).is_ok());
    for bad in ["null", "[]", "not-json", r#"{"id":42}"#] {
        assert!(json.evaluate(bad, None).is_err())
    }
    let pattern = check(json!({"kind":"pattern","pattern":r"(?m)^version=[0-9]+$"}));
    assert!(pattern.evaluate("name=A\nversion=2", None).is_ok());
    assert!(pattern.evaluate("version=two", None).is_err());
}

#[test]
fn generic_units_filters_and_handoff_do_not_weaken_final_check() {
    for (unit, n) in [("characters", 5), ("bytes", 7), ("words", 3), ("lines", 2)] {
        let c = check(json!({"kind":"text_length","unit":unit,"min":n,"max":n}));
        assert!(c.evaluate("文 a\n1", None).is_ok());
        assert!(c.evaluate("x", None).is_err());
    }
    let c = check(
        json!({"kind":"text_length","skip_first_line":true,"filter":"[0-9]","min":2,"handoff_min":3,"max":4}),
    );
    assert!(c.for_handoff().evaluate("foo123\nabc12", None).is_err());
    assert!(c.for_handoff().evaluate("foo123\nabc123", None).is_ok());
    assert!(c.evaluate("foo123\nabc12", None).is_ok());
    assert!(c.evaluate("foo123\nabc12345", None).is_err());
}

#[test]
fn composed_validators_round_trip_without_changing_constraints() {
    let check: OutputCheck = from_value(json!({
        "path":"report.md",
        "validators":[
            {"kind":"markdown_heading"},
            {"kind":"text_length","filter":"[A-Z]","skip_first_line":true,"min":2,"max":4,"handoff_min":3}
        ],
        "max_revisions":2,
        "review_revisions":1
    })).unwrap();
    let restored: OutputCheck = from_value(json!(check)).unwrap();
    assert_eq!(restored, check);
    assert!(restored.evaluate("# ABC\none A", None).is_err());
    assert!(restored.evaluate("\u{feff}# Report\nAB", None).is_ok());
    assert!(
        restored
            .for_handoff()
            .evaluate("# Report\nAB", None)
            .is_err()
    );
    assert!(
        restored
            .for_handoff()
            .evaluate("# Report\nABC", None)
            .is_ok()
    );
    assert!(restored.evaluate("Report\nABC", None).is_err());
}

#[test]
fn bad_rules_are_rejected_before_execution() {
    for value in [
        json!({"path":"../out"}),
        json!({"path":"out","max_revisions":3}),
        json!({"path":"out","review_revisions":3}),
        json!({"path":"out","validators":[{"kind":"text_length","min":3,"handoff_min":2}]}),
        json!({"path":"out","validators":null}),
        json!({"path":"out","validators":[]}),
        json!({"path":"out","validators":[{"kind":"non_empty"}],"unsupported":false}),
        json!({"path":"out","validators":[{"kind":"command","command":"pwd"}]}),
        json!({"path":"out","validators":[{"kind":"pattern","pattern":"("}]}),
        json!({"path":"out","validators":[{"kind":"text_length","min":5,"max":4}]}),
        json!({"path":"out","validators":[{"kind":"text_length","filter":"a","unit":"words"}]}),
        json!({"path":"out","validators":[{"kind":"unknown"}]}),
        json!({"path":"out","validators":vec![json!({"kind":"non_empty"});9]}),
    ] {
        assert!(from_value::<OutputCheck>(value.clone()).is_err(), "{value}");
    }
    let command = json!({"tasks":[{"temporary":{"role":"build"},"depends_on":[],"read_only":false,
      "task":"build","check":{"path":"out","validators":[{"kind":"command"}]}}]});
    assert!(crate::SkillPlan::from_skill(command.clone()).is_ok());
    assert!(crate::SkillPlan::from_model(command).is_err());
}
