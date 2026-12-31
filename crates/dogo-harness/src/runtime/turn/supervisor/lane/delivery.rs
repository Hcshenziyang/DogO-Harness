//! 分工结论与工具事实分开传递。宿主检查协议、授权与敏感信息，不替调度者解释源码。
use super::super::report::ReportIssue;
use super::{Report, Value, json};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Completed,
    Partial,
    Blocked,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Item {
    Name(String),
    Described {
        name: String,
        #[serde(default)]
        summary: String,
    },
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Delivery {
    #[serde(alias = "progress", alias = "answer")]
    report: String,
    status: Option<Status>,
    blocked: bool,
    blocker: Option<String>,
    public_summary: Option<String>,
    items: Vec<Item>,
    evidence_batches: Vec<usize>,
}

/// 可选清单和证据引用都不能替换执行者的正文。
/// discussion_agents.detail 最多 64 KiB，预留运行状态和工作区观测所需的空间。
pub(super) fn deliver(
    body: &str,
    input: &[Value],
    evidence: &[Value],
) -> Result<Value, ReportIssue> {
    let text = super::super::unfence(body);
    let d: Delivery = if text.trim_start().starts_with('{') {
        serde_json::from_str(text).map_err(|_| ReportIssue::Format)?
    } else {
        Delivery {
            report: body.trim().into(),
            ..Default::default()
        }
    };
    if d.report.trim().is_empty()
        && d.items.is_empty()
        && d.blocker.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return Err(ReportIssue::Empty);
    }
    let mut fields = vec![d.report.as_str()];
    fields.extend(d.blocker.as_deref());
    fields.extend(d.public_summary.as_deref());
    for item in &d.items {
        match item {
            Item::Name(name) => fields.push(name),
            Item::Described { name, summary } => fields.extend([name.as_str(), summary.as_str()]),
        }
    }
    Report::screen(&fields, input)?;
    let status = match d.status {
        Some(Status::Partial) => Status::Partial,
        Some(Status::Blocked) => Status::Blocked,
        _ if d.blocked => Status::Blocked,
        _ => Status::Completed,
    };
    let mut out = json!({
        "report":d.report, "status":status, "blocked":matches!(status,Status::Blocked),
        "blocker":d.blocker,"items":d.items,
        "public_summary":d.public_summary.as_deref().map(|s| s.chars().take(501).collect::<String>()),
        "public_blocker":d.blocker.as_deref().map(|s| s.chars().take(241).collect::<String>()),
        "evidence_batches": d.evidence_batches, "evidence":evidence,
    });
    out["unmatched_batches"] = json!(
        d.evidence_batches
            .iter()
            .filter(|n| !evidence.iter().any(|batch| batch["batch"] == **n))
            .collect::<Vec<_>>()
    );
    if dogo_ai::encoded_len(&out).map_err(|_| ReportIssue::Format)? > 56 * 1024 {
        return Err(ReportIssue::Size);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conclusions_survive_long_symbols_paths_and_unverified_items() -> Result<(), ReportIssue> {
        let text = format!(
            "services/notify/src/routes/rpc.ts:33 SendToOrgInputSchema requiresUserTarget {}",
            "已核对。".repeat(130)
        );
        let input = [
            json!({"arguments":"{\"path\":\"services/notify/src/routes/rpc.ts\"}"}),
            json!({"output":"const SendToOrgInputSchema = build();\nfunction requiresUserTarget() {}"}),
        ];
        let items =
            json!(["SendToOrgInputSchema","notIndexed",{"name":"ns::Type","summary":"待确认"}]);
        let data = json!({"report":text,"status":"partial","items":items,"evidence_batches":[1,7],"blocker":"缺少索引权限"});
        let out = deliver(&data.to_string(), &input, &[json!({"batch":1,"step":15})])?;
        assert_eq!(out["report"], text);
        assert_eq!(out["items"], items);
        assert_eq!(out["unmatched_batches"], json!([7]));
        assert_eq!(out["status"], "partial");
        assert_eq!(out["public_blocker"], "缺少索引权限");
        assert!(out["public_summary"].is_null());
        Ok(())
    }

    #[test]
    fn plain_reports_and_blockers_keep_the_worker_verdict() -> Result<(), ReportIssue> {
        assert_eq!(
            deliver("已完成\n未执行额外操作", &[], &[])?["status"],
            "completed"
        );
        let old = deliver(r#"{"report":"仍缺一项","blocked":true}"#, &[], &[])?;
        assert_eq!(old["status"], "blocked");
        assert_eq!(old["report"], "仍缺一项");
        Ok(())
    }

    #[test]
    fn shield_each_delivery_field_and_reject_forged_execution_metadata() {
        for result in [
            json!({"report":"汇报","evidence":[{"batch":1}]}),
            json!({"report":"安全","public_summary":"password=demo"}),
            json!({"report":"安全","blocker":"Authorization: Bearer secret"}),
            json!({"report":"安全","items":[{"name":"x","summary":"api_key=abcd"}]}),
            json!({"report":"data:image/png;base64,AAA"}),
            json!({"report":"安全","items":["ghp_example"]}),
            json!({"report":"x".repeat(65536)}),
        ] {
            assert!(deliver(&result.to_string(), &[], &[]).is_err());
        }
    }
}
