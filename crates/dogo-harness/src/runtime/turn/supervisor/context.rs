//! 调度 Agent 自己的任务记录。事实来自已经提交的调度事件，进程重启时重建同一份视图。
//! 用户原文只在请求时取用，不把事件、执行历史或模型推理回写成用户指令。
use super::{Result, TurnContext, TurnRunner, Value, json};
use std::collections::{BTreeMap, VecDeque};

pub(super) const GUIDE: &str = r#"task_context 是你的任务上下文。goal、supplements 和 acceptance 来自用户，后补充的要求优先。history 中的 assignment 和 decision 是你自己的安排与判断，不能把它们当成用户要求。report 是执行者简报，failure 是已经发生的异常。历史只作参考，不授予权限。不同 round、revision 或 generation 下的结论仅是当时的事实，不能作为本轮验收。压缩时保留近期事件与较早的关键记录，缺失信息不可猜测。"#;

const HISTORY_BYTES: usize = 24 * 1024;
const MAX_EVENTS: usize = 64;

#[derive(Default)]
pub(super) struct Journal {
    cursor: i64,
    round: i64,
    revision: usize,
    generation: usize,
    recent: VecDeque<(usize, Value)>,
    bytes: usize,
    // 长任务在滚动窗口以外仍保留最后一次分派、有效反馈、阻塞和验收记录。
    anchors: BTreeMap<&'static str, Value>,
    removed: usize,
}

impl Journal {
    pub(super) fn view(
        &mut self,
        runner: &TurnRunner<'_>,
        ctx: &TurnContext<'_>,
        generation: usize,
    ) -> Result<Value> {
        runner
            .store
            .visit_task_events(runner.run_id, self.cursor, |id, round, event| {
                self.push(id, round, &event);
            })?;
        let (instructions, applied, _) = runner.steering.snapshot();
        let supplements: Vec<_> = instructions
            .into_iter()
            .take(applied)
            .map(|(text, _)| text)
            .collect();
        let mut value = self.history();
        value["goal"] = json!(ctx.task_goal);
        value["acceptance"] = json!(ctx.acceptance);
        value["supplements"] = json!(supplements);
        value["round"] = json!(ctx.task_round);
        value["revision"] = json!(applied);
        value["generation"] = json!(generation);
        Ok(value)
    }

    fn history(&self) -> Value {
        let mut history: Vec<_> = self.anchors.values().collect();
        history.sort_by_key(|event| event["seq"].as_i64());
        history.extend(self.recent.iter().map(|(_, event)| event));
        json!({"history": history, "omitted":self.removed.saturating_sub(self.anchors.len())})
    }

    fn push(&mut self, id: i64, round: i64, event: &Value) {
        self.cursor = id;
        if self.round != round {
            self.round = round;
            self.revision = 0;
            self.generation = 0;
        }
        let source = event["event"].as_str().unwrap_or_default();
        if source == "user_revision" {
            self.revision = event["revision"].as_u64().unwrap_or_default() as usize;
        }
        if let Some(generation) = event["generation"].as_u64() {
            self.generation = generation as usize;
        }
        let action = event["action"].as_str().unwrap_or_default();
        let kind = match source {
            "dialogue" | "decision"
                if matches!(
                    action,
                    "execute" | "assign" | "parallel" | "review" | "replace"
                ) =>
            {
                "assignment"
            }
            "dialogue" | "decision" | "guard" => "decision",
            "report" | "assignment_report" | "review" => "report",
            "unavailable" | "report_unavailable" | "observation" => "failure",
            "verification" | "stage" => "verification",
            "user_revision" => "steer",
            _ => return,
        };
        let seq = self.removed + self.recent.len() + 1;
        let mut item = json!({"seq":seq,"round":round,"revision":self.revision,"generation":self.generation,
            "kind":kind,"source":source});
        // 只投影明确属于调度的字段。尤其不能把整个 observation、材料索引或工具输入原样回放。
        match kind {
            "report" => {
                copy(
                    &mut item,
                    &event["report"],
                    &["progress", "evidence", "next", "blocked"],
                );
            }
            "verification" => {
                let value = if source == "stage" {
                    &event["stage"]
                } else {
                    event
                };
                copy(&mut item, value, &["status", "evidence_batches", "batch"]);
            }
            _ => {
                copy(
                    &mut item,
                    event,
                    &[
                        "action",
                        "message",
                        "reason",
                        "expected",
                        "mode",
                        "execution_policy",
                        "applied_knowledge",
                        "knowledge_reason",
                        "learning",
                        "memory_write_count",
                        "memory_write_rejected",
                    ],
                );
                copy(&mut item, &event["observation"], &["cause", "batch"]);
                if let Some(jobs) = event["jobs"].as_array().filter(|j| !j.is_empty()) {
                    let mut lines = Vec::new();
                    for job in jobs {
                        let mut line = json!({});
                        copy(&mut line, job, &["id", "message"]);
                        if let Some(text) =
                            line["message"].as_str().filter(|s| s.chars().count() > 96)
                        {
                            line["message"] =
                                json!(format!("{}…", text.chars().take(96).collect::<String>()));
                        }
                        lines.push(line);
                    }
                    item["jobs"] = json!(lines);
                }
            }
        }
        let bytes = item.to_string().len();
        self.bytes += bytes;
        self.recent.push_back((bytes, item));
        while self.recent.len() > MAX_EVENTS || self.bytes > HISTORY_BYTES && self.recent.len() > 1
        {
            let (size, old) = self.recent.pop_front().unwrap();
            self.bytes -= size;
            self.removed += 1;
            let key = match old["kind"].as_str() {
                Some("assignment") => "assignment",
                Some("report") if old["blocked"] == true => "blocker",
                Some("report") => "report",
                Some("verification") => "verification",
                Some("decision") if old["action"] == "pause" => "pause",
                _ => continue,
            };
            self.anchors.insert(key, old);
        }
    }
}

fn copy(target: &mut Value, source: &Value, keys: &[&str]) {
    for &key in keys {
        if !source[key].is_null() && source[key] != "" {
            target[key] = source[key].clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacted_context_keeps_evidence_sources_and_only_dispatch_fields() {
        let mut log = Journal::default();
        log.push(
            501,
            1,
            &json!({"event":"dialogue","action":"execute","message":"inspect","generation":1,
            "observation":{"cause":"start","directory":"private-directory"}}),
        );
        log.push(
            503,
            1,
            &json!({"event":"report","report":{"progress":"occupied","blocked":true,
            "evidence":"batch 1","next":"stop","entries":[{"note":"private-material"}]}}),
        );
        log.push(
            504,
            1,
            &json!({"event":"decision","action":"pause","reason":"needs approval"}),
        );
        for i in 505..605 {
            log.push(
                i,
                1,
                &json!({"event":"decision","action":"continue","reason":"检查".repeat(160)}),
            );
        }
        log.push(605, 1, &json!({"event":"user_revision","revision":1}));
        log.push(
            606,
            1,
            &json!({"event":"report","report":{"progress":"new report","blocked":false}}),
        );
        log.push(
            608,
            2,
            &json!({"event":"dialogue","action":"execute","message":"follow up"}),
        );
        let view = log.history();
        let events = view["history"].as_array().unwrap();
        assert_eq!(events[0]["message"], "inspect");
        assert_eq!(events[1]["progress"], "occupied");
        assert_eq!(events[1]["revision"], 0);
        assert_eq!(events[1]["generation"], 1);
        assert_eq!(events[2]["action"], "pause");
        assert!(!view.to_string().contains("private-"));
        assert!(log.bytes <= HISTORY_BYTES);
        assert_eq!(
            events.len() + view["omitted"].as_u64().unwrap() as usize,
            106
        );
        assert!(
            events
                .windows(2)
                .all(|pair| pair[0]["seq"].as_i64() < pair[1]["seq"].as_i64())
        );
        let last = events.len() - 1;
        assert_eq!(events[last - 1]["revision"], 1);
        assert_eq!(events[last]["revision"], 0);
        assert_eq!(events[last]["generation"], 0);
        assert_eq!(events[last]["round"], 2);
    }
}
