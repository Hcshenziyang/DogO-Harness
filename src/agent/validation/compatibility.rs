//! 旧版 Skill、手动模板、排队任务和恢复快照都通过这里转为统一声明。
//! 新版只写 validators，拒绝混合格式，避免静默丢弃约束。
use super::{OutputCheck, Unit, Validator};
use serde::Deserialize;

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    path: String,
    #[serde(default, deserialize_with = "provided")]
    #[serde(skip_serializing_if = "Option::is_none")]
    validators: Option<Vec<Validator>>,
    #[serde(default, deserialize_with = "provided")]
    heading: Option<bool>,
    #[serde(default, deserialize_with = "provided")]
    min_han: Option<usize>,
    #[serde(default, deserialize_with = "provided")]
    max_han: Option<usize>,
    #[serde(default, deserialize_with = "provided")]
    #[serde(skip_serializing_if = "Option::is_none")]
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

// 老版本将配置的 JSON 字节纳入完成记录和返工副本的校验。
// 仅允许能重新解析为完全相同规则的旧表示，不允许略去新增限制。
impl OutputCheck {
    pub(crate) fn previous_encoding(&self) -> Option<String> {
        let [
            _,
            Validator::TextLength {
                min,
                max,
                handoff_min,
                skip_first_line,
                ..
            },
        ] = self.validators.as_slice()
        else {
            return None;
        };
        let prior = Input {
            path: self.path.clone(),
            validators: None,
            heading: Some(*skip_first_line),
            min_han: Some(*min),
            max_han: Some(*max),
            draft_min_han: (*handoff_min > 0).then_some(*handoff_min),
            max_revisions: self.max_revisions,
            review_revisions: self.review_revisions,
        };
        if Self::try_from(prior.clone()).ok().as_ref() != Some(self) {
            return None;
        }
        serde_json::to_string(&prior).ok()
    }
}
