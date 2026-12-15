//! 旧版 Skill、手动模板、排队任务和恢复快照都通过这里转为统一声明。
//! 新版只写 validators，拒绝混合格式，避免静默丢弃约束。
use super::{OutputCheck, Unit, Validator};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    path: String,
    #[serde(default, deserialize_with = "provided")]
    validators: Option<Vec<Validator>>,
    #[serde(default, deserialize_with = "provided")]
    heading: Option<bool>,
    #[serde(default, deserialize_with = "provided")]
    min_han: Option<usize>,
    #[serde(default, deserialize_with = "provided")]
    max_han: Option<usize>,
    #[serde(default, deserialize_with = "provided")]
    draft_min_han: Option<usize>,
    #[serde(default)]
    max_revisions: usize,
    #[serde(default)]
    review_revisions: usize,
}

// 缺省与显式 null 分开，错误配置不能退回默认检查。
fn provided<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl TryFrom<Input> for OutputCheck {
    type Error = &'static str;
    fn try_from(input: Input) -> Result<Self, Self::Error> {
        let old = input.heading.is_some()
            || input.min_han.is_some()
            || input.max_han.is_some()
            || input.draft_min_han.is_some();
        let validators = match input.validators {
            Some(_) if old => return Err("旧版交付检查字段不能与 validators 混用"),
            Some(rules) => rules,
            None if old => {
                let heading = input.heading.unwrap_or(false);
                vec![
                    if heading {
                        Validator::MarkdownHeading {}
                    } else {
                        Validator::NonEmpty {}
                    },
                    Validator::TextLength {
                        unit: Unit::Characters,
                        filter: r"[\x{3400}-\x{4DBF}\x{4E00}-\x{9FFF}\x{20000}-\x{2A6DF}]".into(),
                        skip_first_line: heading,
                        min: input.min_han.unwrap_or(0),
                        max: input.max_han.unwrap_or(0),
                        handoff_min: input.draft_min_han.unwrap_or(0),
                    },
                ]
            }
            None => vec![Validator::NonEmpty {}],
        };
        let check = Self {
            path: input.path,
            validators,
            max_revisions: input.max_revisions,
            review_revisions: input.review_revisions,
        };
        check.validate()?;
        Ok(check)
    }
}
