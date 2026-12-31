//! 只在原讨论内提供分工报告。目录和分页都从已审核的交付结果读取，不能用来翻阅执行历史。
use super::{Value, json};

const PAGE_CHARS: usize = 8192;
pub(super) const SECTIONS: [&str; 6] = [
    "report",
    "blocker",
    "items",
    "evidence",
    "evidence_batches",
    "unmatched_batches",
];

pub(super) fn overview(agent: &Value) -> Value {
    let d = &agent["detail"];
    let mut result = json!({"id":agent["id"], "status":agent["status"], "model":d["model"],
        "blocked":d["blocked"], "merged":d["merged"], "workspace_id":d["workspace_id"],
        "staged":d["staged"], "freshness":d["freshness"], "drift":d["drift"]});
    let mut more = Vec::new();
    for key in SECTIONS {
        let value = &d[key];
        if dogo_ai::encoded_len(value).unwrap_or(usize::MAX) <= 2048 {
            result[key] = value.clone();
        } else {
            more.push(key);
            result[key] = match value.as_str() {
                Some(text) => json!(text.chars().take(512).collect::<String>()),
                None => json!({"count":value.as_array().map(Vec::len)}),
            };
        }
    }
    if !more.is_empty() {
        result["more"] = json!(more);
    }
    result
}

/// 文本直接读取，结构化条目按 JSON 分页。按 Unicode 字符定位，避免跨页截断汉字。
pub(super) fn page(agents: &[Value], discussion: i64, args: &Value) -> Value {
    let rejected = || json!({"operation":"read_agent_report","status":"rejected","executed":false,"reason":"仅可按本次讨论内的执行者和有效字段、偏移读取已提交的报告"});
    let Some(id) = args["agent_id"]
        .as_i64()
        .or_else(|| args["agent_id"].as_str()?.parse().ok())
    else {
        return rejected();
    };
    let Some(agent) = agents.iter().find(|a| {
        a["id"] == id
            && a["discussion_id"] == discussion
            && matches!(
                a["status"].as_str(),
                Some("completed" | "partial" | "blocked")
            )
    }) else {
        return rejected();
    };
    let part = match args.get("section") {
        None => "report",
        Some(v) => match v.as_str() {
            Some(s) if SECTIONS.contains(&s) => s,
            _ => return rejected(),
        },
    };
    let offset = match args.get("offset") {
        None => 0,
        Some(n) => match n.as_u64().and_then(|x| usize::try_from(x).ok()) {
            Some(n) => n,
            None => return rejected(),
        },
    };
    let raw = &agent["detail"][part];
    let text = match raw {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let length = text.chars().count();
    if offset > length {
        return rejected();
    }
    let chunk: String = text.chars().skip(offset).take(PAGE_CHARS).collect();
    let end = offset + chunk.chars().count();
    json!({"operation":"read_agent_report","status":"completed","agent_id":id,"section":part,
        "text":chunk,"length":length,"offset":offset,"next_offset":(end<length).then_some(end)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_pages_are_scoped_and_reassemble_unicode() {
        let text = "核实一项。".repeat(2200);
        let agents = [json!({"id":7,"discussion_id":2,"status":"partial",
            "detail":{"report":text,"blocker":"缺少依据","other":"private"}})];
        let summary = overview(&agents[0]);
        assert_eq!(summary["more"], json!(["report"]));
        assert_eq!(summary["blocker"], "缺少依据");
        let first = page(&agents, 2, &json!({"agent_id":"7"}));
        assert_eq!(first["next_offset"], PAGE_CHARS);
        let last = page(
            &agents,
            2,
            &json!({"agent_id":7,"offset":first["next_offset"]}),
        );
        assert_eq!(
            format!(
                "{}{}",
                first["text"].as_str().unwrap(),
                last["text"].as_str().unwrap()
            ),
            text
        );
        assert!(last["next_offset"].is_null());
        for (discussion, args) in [
            (1, json!({"agent_id":7})),
            (2, json!({"agent_id":7,"section":"other"})),
            (2, json!({"agent_id":7,"offset":-1})),
        ] {
            assert_eq!(page(&agents, discussion, &args)["status"], "rejected")
        }
    }
}
