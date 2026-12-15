//! 交付检查只解释声明。文件由受限的工作区读取，命令统一交给主助手的验证环节。
//! 快速反馈、步骤交接与最终合并复用同一套文本规则，不允许 Skill 提供可执行代码。
mod compatibility;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "compatibility::Input")]
pub(crate) struct OutputCheck {
    pub path: String,
    validators: Vec<Validator>,
    pub max_revisions: usize,
    pub review_revisions: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Unit {
    #[default]
    Characters,
    Bytes,
    Lines,
    Words,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Validator {
    FileExists {},
    FileChanged {},
    NonEmpty {},
    MarkdownHeading {},
    JsonObject {
        #[serde(default)]
        keys: Vec<String>,
    },
    Pattern {
        pattern: String,
    },
    TextLength {
        #[serde(default)]
        unit: Unit,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        filter: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        skip_first_line: bool,
        #[serde(default)]
        min: usize,
        #[serde(default)]
        max: usize,
        #[serde(default, skip_serializing_if = "is_zero")]
        handoff_min: usize,
    },
    // 仅引用用户配置的验证命令。不得在 Skill、模型计划或工具反馈中携带命令正文。
    Command {},
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

// 使用有编译大小限制、无回溯的表达式。计数只对单个 Unicode 标量匹配，
// 避免对任意长后缀反复匹配，也避免空匹配造成计数歧义。
fn matcher(source: &str, scalar: bool) -> Result<Regex, &'static str> {
    if source.trim().is_empty() || source.len() > 512 {
        return Err("检查表达式须为 1–512 字节");
    }
    let pattern = if scalar {
        format!(r"\A(?:{source})\z")
    } else {
        source.to_owned()
    };
    RegexBuilder::new(&pattern)
        .size_limit(512 * 1024)
        .nest_limit(32)
        .build()
        .map_err(|_| "检查表达式无效或过于复杂")
}

impl Validator {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::TextLength {
                unit,
                filter,
                min,
                max,
                handoff_min,
                ..
            } => {
                if *min.max(handoff_min) > 65536
                    || *max > 65536
                    || (*handoff_min > 0 && handoff_min < min)
                    || (*max > 0 && min.max(handoff_min) > max)
                {
                    return Err("请核对长度范围与交接下限，最大支持 65536");
                }
                if !filter.is_empty() {
                    if !matches!(unit, Unit::Characters) {
                        return Err("只有字符计数可指定字符过滤条件");
                    }
                    matcher(filter, true)?;
                }
            }
            Self::Pattern { pattern } => {
                matcher(pattern, false)?;
            }
            Self::JsonObject { keys }
                if keys.len() > 32
                    || keys
                        .iter()
                        .any(|key| key.trim().is_empty() || key.len() > 128) =>
            {
                return Err("JSON 必需字段最多 32 个，每个字段名为 1–128 字节");
            }
            _ => {}
        }
        Ok(())
    }

    fn evaluate(&self, text: &str, before: Option<&str>) -> Result<String, String> {
        match self {
            Self::FileExists {} => Ok("文件存在".into()),
            Self::FileChanged {} if before == Some(text) => {
                Err("文件内容与基线相同，请检查本次修改是否已成功保存".into())
            }
            Self::FileChanged {} => Ok("文件内容已更改".into()),
            Self::NonEmpty {} => {
                if text.trim().is_empty() {
                    return Err("文件不能为空".into());
                }
                Ok("非空".into())
            }
            Self::MarkdownHeading {} => {
                let (title, body) = text.split_once('\n').unwrap_or((text, ""));
                if title
                    .trim_start_matches('\u{feff}')
                    .strip_prefix("# ")
                    .is_none_or(|s| s.trim().is_empty())
                    || body.trim().is_empty()
                {
                    return Err("需要以 Markdown 一级标题开头，下一行起须有内容".into());
                }
                Ok("一级标题有效".into())
            }
            Self::JsonObject { keys } => {
                let obj: serde_json::Map<String, Value> =
                    serde_json::from_str(text).map_err(|_| "需要有效的 JSON 对象")?;
                for key in keys {
                    if !obj.contains_key(key) {
                        return Err(format!("JSON 缺少字段 {key}"));
                    }
                }
                Ok("JSON 结构有效".into())
            }
            Self::Pattern { pattern } => {
                if !matcher(pattern, false)?.is_match(text) {
                    return Err(format!("内容不匹配表达式 {pattern}"));
                }
                Ok("表达式匹配".into())
            }
            Self::TextLength {
                unit,
                filter,
                skip_first_line,
                min,
                max,
                ..
            } => {
                let body = if *skip_first_line {
                    text.split_once('\n').map_or("", |(_, s)| s)
                } else {
                    text
                };
                let (n, label) = match unit {
                    Unit::Characters if !filter.is_empty() => {
                        let re = matcher(filter, true)?;
                        let mut buf = [0; 4];
                        (
                            body.chars()
                                .filter(|c| re.is_match(c.encode_utf8(&mut buf)))
                                .count(),
                            "个匹配字符",
                        )
                    }
                    Unit::Characters => (body.chars().count(), "个字符"),
                    Unit::Bytes => (body.len(), "字节"),
                    Unit::Lines => (body.lines().count(), "行"),
                    Unit::Words => (body.split_whitespace().count(), "个空白分隔词"),
                };
                let measured = format!("{n} {label}");
                if n < *min {
                    return Err(format!(
                        "{measured}，还差 {} {label}，要求至少 {min}",
                        min - n
                    ));
                }
                if *max > 0 && n > *max {
                    return Err(format!(
                        "{measured}，超出 {} {label}，要求最多 {max}",
                        n - max
                    ));
                }
                Ok(measured)
            }
            Self::Command {} => Ok("命令待合并后验证".into()),
        }
    }
}

impl OutputCheck {
    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if self.path.trim().is_empty()
            || self.path.len() > 512
            || self
                .path
                .chars()
                .any(|c| c.is_control() || matches!(c, '\\' | ':'))
            || self
                .path
                .split('/')
                .any(|p| p.is_empty() || p.starts_with('.'))
            || self.max_revisions > 2
            || self.review_revisions > 2
        {
            return Err("请使用工作目录内的普通文件和最多两次返工");
        }
        if !(1..=8).contains(&self.validators.len()) {
            return Err("每个交付文件须配置 1–8 条检查规则");
        }
        for rule in &self.validators {
            rule.validate()?
        }
        Ok(())
    }

    pub(crate) fn requires_command(&self) -> bool {
        self.validators
            .iter()
            .any(|v| matches!(v, Validator::Command {}))
    }

    // 交接可以比成品要求更高。仅调整副本，最终复核仍使用计划中保存的原始范围。
    pub(crate) fn for_handoff(&self) -> Self {
        let mut check = self.clone();
        for rule in &mut check.validators {
            if let Validator::TextLength {
                min, handoff_min, ..
            } = rule
            {
                *min = (*min).max(*handoff_min);
                *handoff_min = 0;
            }
        }
        check
    }

    /// 候选文件必须已读到。before 为 None 表示基线没有该文件（本次为新建）。
    pub(crate) fn evaluate(&self, text: &str, before: Option<&str>) -> Result<String, String> {
        let mut reports = vec![format!("文件 {}", self.path)];
        for rule in &self.validators {
            reports.push(
                rule.evaluate(text, before)
                    .map_err(|error| format!("文件 {} · {error}", self.path))?,
            );
        }
        Ok(reports.join(" · "))
    }

    /// 只回传可精确定位的短片段，方便 edit_file 修改。总计最多 4 × 40 个字符。
    pub(crate) fn anchors(&self, text: &str) -> Vec<String> {
        let skip = self.validators.iter().any(|v| {
            matches!(
                v,
                Validator::MarkdownHeading {}
                    | Validator::TextLength {
                        skip_first_line: true,
                        ..
                    }
            )
        });
        let lines: Vec<_> = text
            .lines()
            .skip(usize::from(skip))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let mut out = Vec::new();
        for group in lines.chunks(lines.len().div_ceil(4).max(1)) {
            if let Some(snippet) = group.iter().rev().take(8).find_map(|line| {
                let start = line.char_indices().rev().nth(39).map_or(0, |(pos, _)| pos);
                let tail = &line[start..];
                (text.match_indices(tail).take(2).count() == 1).then(|| tail.to_owned())
            }) {
                out.push(snippet);
            }
        }
        out
    }

    /// 模型只能选择纯数据规则，命令要求和审查后返工由用户编排。
    pub(crate) fn schema() -> Value {
        let bound = json!({"type":"integer","minimum":0,"maximum":65536});
        json!({"type":"object","additionalProperties":false,"required":["path"],"properties":{
            "path":{"type":"string","description":"交付文件相对路径，默认检查非空"},
            "validators":{"type":"array","minItems":1,"maxItems":8,"items":{"type":"object","additionalProperties":false,"required":["kind"],"properties":{
                "kind":{"type":"string","enum":["file_exists","file_changed","non_empty","markdown_heading","text_length","json_object","pattern"]},
                "unit":{"type":"string","enum":["characters","bytes","words","lines"]},
                "min":bound,"max":bound,"handoff_min":bound,"skip_first_line":{"type":"boolean"},
                "filter":{"type":"string","description":"仅 text_length 字符计数，正则匹配单个字符"},
                "keys":{"type":"array","items":{"type":"string"},"description":"json_object 必需字段"},
                "pattern":{"type":"string","description":"pattern 检查的正则表达式"}
            }}},
            "max_revisions":{"type":"integer","minimum":0,"maximum":2}
        }})
    }
}

#[cfg(test)]
mod tests;
