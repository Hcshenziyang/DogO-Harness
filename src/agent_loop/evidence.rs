//! Only the reviewer's read result contains the markers. The writer's file
//! and the original project's contents are never annotated.
use super::TurnContext;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    id: String,
    quote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finding {
    references: Vec<Reference>,
    finding: String,
    inconsistent: bool,
}

pub(super) struct Evidence {
    report: String,
    pub inconsistent: bool,
}

pub(super) fn schema() -> Value {
    json!({
        "name":"record_evidence", "type":"function", "strict":false,
        "description":"单独记录事实。逐项核对本版片段编号和短引文，程序返回对应的完整片段。此步不提交裁决。",
        "parameters":{"type":"object","additionalProperties":false,
            "required":["references","finding","inconsistent"],
            "properties":{
                "references":{"type":"array","minItems":1,"maxItems":4,
                    "items":{"type":"object","additionalProperties":false,"required":["id","quote"],
                        "properties":{
                            "id":{"type":"string","description":"本版 read_file 的方括号内编号，如 1.3"},
                            "quote":{"type":"string","minLength":1,"maxLength":120,"description":"这个编号后面的连续原文。只复制与判断有关的 4 至 12 个字，不改写，不加引号或省略号。"}
                        }},
                    "description":"选择最能核实用户要求的原文证据，每处编号只能用一次。"},
                "finding":{"type":"string","maxLength":600,"description":"结合所选片段解释事实能否同时成立，指出与用户要求的冲突。程序附上引文，无需重复编号。"},
                "inconsistent":{"type":"boolean","description":"发现事实不能同时成立或文件明确违反要求时，必须填 true。不得以揣测作者意图为由忽略矛盾。"}
            }
        }
    })
}

// Keep quotes short even for a single long line. The same segmentation
// function runs when showing the evidence and when resolving references.
fn passages(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let end = text
            .char_indices()
            .enumerate()
            .find_map(|(i, (p, c))| {
                let end = p + c.len_utf8();
                if i == 119 || c == '\n' {
                    return Some(end);
                }
                if !matches!(c, '。' | '！' | '？') {
                    return None;
                }
                // 连续句末标点、尾引号和右括号属于同一片段。避免给孤立的右引号编号。
                let suffix: usize = text[end..]
                    .chars()
                    .take(119 - i)
                    .take_while(|c| "。！？’”」』】）》〉»".contains(*c))
                    .map(char::len_utf8)
                    .sum();
                Some(end + suffix)
            })
            .unwrap_or(text.len());
        let (next, remaining) = text.split_at(end);
        text = remaining;
        Some(next)
    })
}

pub fn numbered(file: usize, text: &str) -> String {
    let mut result = String::new();
    let mut number = 0;
    for part in passages(text) {
        if !part.trim().is_empty() {
            number += 1;
            result.push_str(&format!("[{file}.{number}] "));
        }
        result.push_str(part);
    }
    result
}

fn resolve(
    finding: Finding,
    files: impl Iterator<Item = Result<String, String>>,
) -> Result<Evidence, String> {
    let references = finding
        .references
        .iter()
        .map(|r| (r.id.as_str(), r.quote.as_str().trim()))
        .collect::<BTreeMap<_, _>>();
    if !(1..=4).contains(&references.len())
        || references.len() != finding.references.len()
        || references
            .iter()
            .any(|(id, quote)| id.len() > 24 || quote.is_empty() || quote.chars().count() > 120)
        || finding.finding.trim().is_empty()
        || finding.finding.chars().count() > 600
    {
        return Err(
            "请提供 1–4 处不同的片段编号 id、对应的短引文 quote 和不超过 600 字的核对结果".into(),
        );
    }
    let mut excerpts = BTreeMap::new();
    // 只为提交过的短引文找唯一匹配片段。提示不能代替重新提交与逐字检查。
    let mut locations = BTreeMap::<&str, Option<String>>::new();
    for (index, source) in files.enumerate() {
        let text = source?;
        for (n, part) in passages(&text)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .enumerate()
        {
            let id = format!("{}.{}", index + 1, n + 1);
            for (&requested, &quote) in &references {
                if quote.chars().nth(1).is_some() && part.contains(quote) {
                    locations
                        .entry(requested)
                        .and_modify(|entry| *entry = None)
                        .or_insert_with(|| Some(id.clone()));
                }
            }
            if references.contains_key(id.as_str()) {
                excerpts.insert(id, part.to_owned());
            }
        }
    }
    // A valid number can still refer to an unrelated sentence, especially
    // after an edit shifts all subsequent passage numbers.
    let mut problems = vec![];
    let mut quotes = vec![];
    for reference in &finding.references {
        let id = &reference.id;
        let quote = reference.quote.trim();
        match excerpts.get(id) {
            None => problems.push(format!("未找到原文编号 {id}")),
            Some(part) if !part.contains(quote) || (part != quote && quote.chars().count() < 2) => {
                problems.push(format!("编号和引文不匹配，[{id}] 的本版原文为『{part}』"))
            }
            Some(part) => {
                quotes.push(format!("[{id}]『{part}』"));
                continue;
            }
        }
        if let Some(Some(correct)) = locations.get(id.as_str()) {
            problems.push(format!(
                "提交给 [{id}] 的引文仅在 [{correct}] 匹配，请核对后重新提交"
            ));
        }
    }
    if !problems.is_empty() {
        return Err(format!(
            "{}。请按本版 read_file 修正编号或摘录连续原文。",
            problems.join("。")
        ));
    }
    let state = if finding.inconsistent {
        "存在冲突"
    } else {
        "未报告冲突"
    };
    Ok(Evidence {
        report: format!(
            "已核对引文 · {}\n模型判断 · {state} · {}",
            quotes.join("、"),
            finding.finding
        ),
        inconsistent: finding.inconsistent,
    })
}

impl Evidence {
    pub fn parse(raw: &str, context: &TurnContext<'_>) -> Result<Self, String> {
        let finding = serde_json::from_str(raw).map_err(|e| format!("取证格式有误 · {e}"))?;
        resolve(
            finding,
            context.review_files.iter().map(|path| {
                if !context.tools.inspected(path) {
                    return Err(format!("请先完整读取 {path} 的当前版本"));
                }
                context.tools.delivery_text(path)
            }),
        )
    }

    pub fn report(&self) -> &str {
        &self.report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_punctuation_stays_in_the_excerpt_within_the_length_cap() {
        let text = "“引用原文？”\n下一行。「保留原文！！」";
        assert_eq!(
            numbered(1, text),
            "[1.1] “引用原文？”\n[1.2] 下一行。[1.3] 「保留原文！！」"
        );
        let text = format!("{}？”。", "文".repeat(119));
        assert_eq!(passages(&text).collect::<String>(), text);
        assert!(passages(&text).all(|s| s.chars().count() <= 120));
    }

    #[test]
    fn markers_resolve_to_verbatim_text_in_the_right_file() {
        let text = format!("标题\r\n\r\n她在左边。他在右边？\n{}结尾", "测".repeat(120));
        assert_eq!(passages(&text).collect::<String>(), text);
        assert_eq!(
            numbered(1, &text),
            format!(
                "[1.1] 标题\r\n\r\n[1.2] 她在左边。[1.3] 他在右边？\n[1.4] {}[1.5] 结尾",
                "测".repeat(120)
            )
        );
        let verify = |ids: &[(&str, &str)]| {
            resolve(
                Finding {
                    references: ids
                        .iter()
                        .map(|&(id, quote)| Reference {
                            id: id.into(),
                            quote: quote.into(),
                        })
                        .collect(),
                    finding: "位置不同".into(),
                    inconsistent: true,
                },
                [Ok(text.clone()), Ok("  独立文件！\n测测".into())].into_iter(),
            )
        };
        let evidence = verify(&[("1.2", "在左边"), ("1.5", "结尾"), ("2.1", "独立文件")]).unwrap();
        assert!(evidence.inconsistent);
        assert_eq!(
            evidence.report(),
            "已核对引文 · [1.2]『她在左边。』、[1.5]『结尾』、[2.1]『独立文件！』\n模型判断 · 存在冲突 · 位置不同"
        );
        let misplaced = verify(&[("1.3", "在左边")]).err().unwrap();
        assert!(misplaced.contains("仅在 [1.2] 匹配"));
        let ambiguous = verify(&[("1.2", "测测")]).err().unwrap();
        assert!(!ambiguous.contains("仅在"));
        let unclear = verify(&[("1.2", "标题"), ("1.3", "不存在")]).err().unwrap();
        assert!(!unclear.contains("提交给 [1.3] 的引文"));
        assert!(verify(&[("1.2", "左边"), ("1.2", "她在")]).is_err());
        assert!(verify(&[("1.2", "左边"), ("2.2", "独立")]).is_err());
        assert!(verify(&[("1.2", "独立文件")]).is_err());
        assert!(verify(&[("1.2", "他在右边")]).is_err());
        assert!(verify(&[("1.2", "  ")]).is_err());
        assert!(verify(&[("1.2", "她")]).is_err());
        assert!(verify(&[("1.2", "自拟的证据")]).is_err());
    }
}
