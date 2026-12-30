//! 复盘只有声明式存储接口。模型可独立选择不学习、维护已有知识或把提议交给人。
//! 本模块不提供工作区、执行者、实验或工具注册接口。
use super::{Result, Value, gaps, json};
use crate::store::SqliteStore;

pub(super) fn requested(data: &Value) -> bool {
    if data["policy"]["enabled"] != true || data["policy"]["reflection"] != true {
        return false;
    }
    let state = &data["state"];
    match state["dialogue"]["learning"].as_str() {
        Some("skip") => false,
        Some("review") => true,
        _ => state["tools_used"] == true || state["decisions"].as_u64().unwrap_or_default() > 0,
    }
}

pub(super) fn query(snapshot: &Value) -> String {
    // 使用已按复盘授权处理过的文本。后来的补充优先，工具正文和目录路径不参与检索。
    let supplements = snapshot["supplements"]
        .as_array()
        .into_iter()
        .flatten()
        .rev();
    supplements
        .chain([&snapshot["input"]])
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) struct Plan {
    candidate: Option<String>,
    lessons: Value,
    changes: Value,
}

impl Plan {
    pub(super) fn prepare(
        mut reply: Value,
        snapshot: &Value,
        known: &Value,
        copied_from_pages: impl FnOnce(&gaps::CopyCheck<'_>) -> Result<bool>,
    ) -> Result<Self> {
        let fields = reply.as_object_mut().ok_or("复盘响应须为对象")?;
        if fields.is_empty()
            || fields
                .keys()
                .any(|key| !matches!(key.as_str(), "changes" | "candidate" | "gap" | "lessons"))
        {
            return Err("复盘响应含未声明操作".into());
        }
        let mut changes = fields.remove("changes").unwrap_or_else(|| json!([]));
        let updates = changes.as_array_mut().ok_or("知识变更须为数组")?;
        let enabled = snapshot["knowledge_enabled"] == true;
        if !enabled && !updates.is_empty() {
            return Err("本轮未授权更新长期知识".into());
        }
        let obstacles = &snapshot["obstacles"];
        // 只有旧响应才生成候选。返回 changes:[] 时即使轨迹里有多次失败也尊重不学习的决定。
        let candidate = if fields.contains_key("candidate") || fields.contains_key("gap") {
            gaps::candidate(&reply, obstacles)?
        } else {
            None
        };
        if enabled
            && updates.len() < 4
            && !updates.iter().any(|change| change["op"] == "propose")
            && let Some(suggestion) = gaps::tool_proposal(&reply, obstacles)
        {
            updates.push(json!({"op":"propose","kind":"new_tool","topic":"待人工评估的工具缺口","content":suggestion}));
        }

        let mut prose = candidate.clone().unwrap_or_default();
        let mut proposal = reply["gap"]["kind"] == "tool";
        let visible = known.as_array().ok_or("复盘缺少知识列表")?;
        for change in updates.iter() {
            if change["op"] == "create" && !change["ttl_seconds"].is_u64() {
                return Err("新建知识时需要明确决定 ttl_seconds（0 表示直至主动遗忘）".into());
            }
            // 只允许修改本次实际展示的条目。保存事务还需再次检查版本和授权。
            if let Some(id) = change.get("id")
                && !visible.iter().any(|row| {
                    row["source"] != "shared"
                        && row["id"] == *id
                        && row["version"] == change["version"]
                })
            {
                return Err("复盘引用了未展示的知识或版本".into());
            }
            for key in ["merge_ids", "related"] {
                if let Some(ids) = change[key].as_array()
                    && ids.iter().any(|id| {
                        !visible
                            .iter()
                            .any(|row| row["source"] != "shared" && row["id"] == *id)
                    })
                {
                    return Err("知识关系超出本次复盘范围".into());
                }
            }
            proposal |= change["op"] == "propose";
            // 对解码后的文字联合查重，不能拆成多条或利用 JSON 转义留存原文。
            for text in [&change["kind"], &change["topic"], &change["content"]]
                .into_iter()
                .chain(change["tags"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
            {
                prose.push_str(text);
            }
        }
        if !updates.is_empty() {
            SqliteStore::validate_supervisor_knowledge(&changes)?;
        }
        if !prose.is_empty() {
            let check = gaps::CopyCheck::new(&prose)?;
            if check.matches(snapshot) || copied_from_pages(&check)? {
                return Err("复盘含任务原文或已中断".into());
            }
        }
        // 能力提议只交给人处理，不能同时借旧版标签隐式成为在线建议。
        let lessons = if proposal || !enabled {
            Value::Null
        } else {
            reply["lessons"].take()
        };
        Ok(Self {
            candidate,
            lessons,
            changes,
        })
    }

    pub(super) fn save(self, store: &SqliteStore, run: i64, version: &str) -> Result<String> {
        let mut details = Vec::new();
        if self.changes.as_array().is_some_and(|v| !v.is_empty()) {
            let saved = store.save_supervisor_knowledge(run, &self.changes)?;
            for item in saved {
                let action = match item["op"].as_str() {
                    Some("propose") => "仅提议，待人工处理",
                    Some("forget") => "已遗忘",
                    Some("merge") => "已合并",
                    Some("update") => "已更新",
                    _ => "已记录",
                };
                details.push(format!("{action} #{} v{}", item["id"], item["version"]));
            }
        }
        // Markdown 导出及原有枚举建议不影响已提交的知识事务。部分成功须如实呈现。
        if let Some(text) = self.candidate {
            match store.supervisor_candidate_with_lessons(run, version, &text, &self.lessons) {
                Ok(()) => details.push("已保存候选，未改变个人策略".to_owned()),
                Err(_) if !details.is_empty() => details.push("候选文档保存失败".to_owned()),
                Err(error) => return Err(error.into()),
            }
        } else if self.lessons.as_array().is_some_and(|tags| !tags.is_empty()) {
            match store.save_supervisor_lessons(run, version, &self.lessons) {
                Ok(()) => details.push("已按本轮信号筛选预设建议".to_owned()),
                Err(_) if !details.is_empty() => details.push("预设建议保存失败".to_owned()),
                Err(error) => return Err(error.into()),
            }
        }
        if details.is_empty() {
            return Ok("本次知识无变化".to_owned());
        }
        Ok(details.join(" · "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepare(input: Value) -> Result<Plan> {
        Plan::prepare(
            input,
            &json!({"knowledge_enabled":true}),
            &json!([]),
            |_| Ok(false),
        )
    }

    #[test]
    fn choosing_whether_to_review_never_overrides_user_settings() {
        let mut data = json!({"policy":{"enabled":true,"reflection":true},"state":{}});
        assert!(!requested(&data));
        data["state"]["decisions"] = json!(1);
        assert!(requested(&data));
        data["state"]["dialogue"] = json!({"learning":"skip"});
        assert!(!requested(&data));
        data["state"]["decisions"] = json!(0);
        data["state"]["dialogue"]["learning"] = json!("review");
        assert!(requested(&data));
        data["policy"]["reflection"] = json!(false);
        assert!(!requested(&data));
    }

    #[test]
    fn learns_without_markdown_and_keeps_human_proposals_out_of_recall() -> Result<()> {
        let store = SqliteStore::open(std::path::Path::new(":memory:"), "test")?;
        let chat = store.create(1, None)?.id;
        let run = |status: &str| -> Result<i64> {
            let id = store.create_run(chat, 1, None, "test", &json!({}))?;
            store.task_context(id, "test")?.unwrap();
            store.supervisor_record(
                id,
                &json!({"policy":{"enabled":true,"reflection":true,"version":"v3"},"state":{}}),
                &json!({"event":"dialogue","action":"execute","observation":{"cause":"start"}}),
            )?;
            store.set_run_status(id, status, None, &[])?;
            Ok(id)
        };
        let origin = run("succeeded")?;
        let plan = prepare(json!({"changes":[
            {"op":"create","kind":"阻碍处理原则","topic":"状态说明","content":"明确受阻时一次汇总已知事实","tags":["状态"],"ttl_seconds":86400},
            {"op":"propose","kind":"new_tool","topic":"能力一","content":"提出更完整的状态读取能力"},
            {"op":"propose","kind":"builtin_tool","topic":"能力二","content":"考虑增加结构化失败信息"},
            {"op":"propose","kind":"harness_core","topic":"能力三","content":"建议区分交付与操作成功"}
        ],"lessons":[{"cause":"start","advice":"verify"}]}))?;
        assert!(plan.candidate.is_none() && plan.lessons.is_null());
        plan.save(&store, origin, "v3")?;
        assert_eq!(store.supervisor_proposals(origin)?.len(), 3);
        let current = run("running")?;
        let records = store.supervisor_knowledge(current, "状态")?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["kind"], "阻碍处理原则");
        assert!(records[0]["expires_at"].is_i64());
        assert!(!json!(records).to_string().contains("能力"));
        let lessons = store.supervisor_lessons(current, "start")?;
        assert_eq!(lessons[0]["suggestions"], json!([]));
        let advice = prepare(json!({"lessons":[{"cause":"start","advice":"verify"}]}))?;
        assert!(advice.candidate.is_none());
        advice.save(&store, origin, "v3")?;
        assert_eq!(
            store.supervisor_lessons(current, "start")?[0]["suggestions"],
            json!(["先补充证据"])
        );
        Ok(())
    }

    #[test]
    fn updates_only_shown_items_and_never_copies_user_or_tool_material() {
        let update = json!({"changes":[{"op":"update","id":1,"version":2,"topic":"状态说明",
            "content":"结论明确时返回已知事实即可，不必额外收集无关信息。","tags":["状态"]}]});
        let shown = json!([{"id":1,"version":2,"content":update["changes"][0]["content"]}]);
        let snapshot = json!({"knowledge_enabled":true});
        assert!(Plan::prepare(update.clone(), &snapshot, &shown, |_| Ok(false)).is_ok());
        assert!(
            Plan::prepare(
                update.clone(),
                &json!({"knowledge_enabled":false}),
                &shown,
                |_| Ok(false)
            )
            .is_err()
        );
        assert!(
            Plan::prepare(
                update.clone(),
                &snapshot,
                &json!([{"id":1,"version":3}]),
                |_| Ok(false)
            )
            .is_err()
        );
        let mut linked = update.clone();
        linked["changes"][0]["related"] = json!([42]);
        assert!(Plan::prepare(linked, &snapshot, &shown, |_| Ok(false)).is_err());
        let same = json!({"knowledge_enabled":true,"input":update["changes"][0]["content"]});
        assert!(Plan::prepare(update.clone(), &same, &shown, |_| Ok(false)).is_err());
        assert!(
            Plan::prepare(update, &snapshot, &shown, |check| Ok(check.matches(&same))).is_err()
        );
        let split = json!({"changes":[{"op":"create","kind":"policy","topic":"秘密样本","content":"不可保留","ttl_seconds":0}]});
        assert!(
            Plan::prepare(
                split,
                &json!({"knowledge_enabled":true,"answer":"秘密样本不可保留"}),
                &json!([]),
                |_| Ok(false)
            )
            .is_err()
        );
    }

    #[test]
    fn legacy_gaps_need_evidence_and_cannot_become_online_suggestions() -> Result<()> {
        let reply = json!({"candidate":null,"gap":{"kind":"tool","suggestion":"确认读取目标状态的可行性"},
            "lessons":[{"cause":"start","advice":"verify"}]});
        let review = |stats| {
            Plan::prepare(
                reply.clone(),
                &json!({"knowledge_enabled":true,"obstacles":stats}),
                &json!([]),
                |_| Ok(false),
            )
        };
        for stats in [
            json!({"failed":1}),
            json!({"failed":2,"denied":1}),
            json!({"not_executed":2}),
        ] {
            let plan = review(stats)?;
            assert_eq!(plan.changes, json!([]));
            assert!(plan.lessons.is_null());
        }
        let proposal = review(json!({"failed":2}))?;
        assert_eq!(proposal.changes[0]["op"], "propose");
        assert_eq!(proposal.changes[0]["kind"], "new_tool");
        assert!(proposal.lessons.is_null());
        Ok(())
    }

    #[test]
    fn a_command_or_delegated_implementation_cannot_become_a_skill() {
        for action in [
            json!({"op":"create","kind":"harness_core","topic":"优化","content":"调整规则"}),
            json!({"op":"create","kind":"skill","topic":"流程","content":"安排执行者修改内置工具"}),
            json!({"op":"create","kind":"workflow","topic":"步骤","content":"绕过审批再执行"}),
            json!({"op":"propose","kind":"new_tool","topic":"提议","content":"说明","execute":true}),
            json!({"op":"create","kind":"skill","topic":"工具","content":"说明","command":"run"}),
        ] {
            assert!(prepare(json!({"changes":[action]})).is_err());
        }
        assert!(prepare(json!({"changes":[],"execute_agent":{}})).is_err());
    }
}
