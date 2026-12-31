//! 提交时的同步回复、分页查询和事件推送复用同一份已提交历史与运行进度。
//! 管理端业务展示暂随历史查询保留，避免本阶段改变既有响应结构和展示语义。
use super::{AttributedMessage, ConversationInfo, assistant_text};
use crate::{
    runtime::{RunResult, RunService},
    store::SqliteStore,
};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(serde::Deserialize, Default)]
pub struct Page {
    limit: Option<u32>,
    before: Option<i64>,
    #[serde(default)]
    timeline: bool,
}

/// 管理端主动查询时可查看命令。同步聊天响应即使来自管理端也只返回公开记录。
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryView {
    Public,
    ManagedReply,
    ManagedPage,
}

impl RunService {
    pub fn history(&self, id: i64, page: Page) -> RunResult<Value> {
        self.with_queues(|q| {
            let info = self.store.info(id)?;
            page_snapshot(
                &self.store,
                &info,
                q.progress(id),
                if self.managed() {
                    HistoryView::ManagedPage
                } else {
                    HistoryView::Public
                },
                page,
            )
        })
    }
}
/// 同步发送返回本轮公开消息。命令原文和执行进度仅供管理端主动查询。
pub(crate) fn snapshot(
    store: &SqliteStore,
    info: &ConversationInfo,
    progress: Value,
    managed: bool,
) -> RunResult<Value> {
    let view = if managed {
        HistoryView::ManagedReply
    } else {
        HistoryView::Public
    };
    page_snapshot(store, info, progress, view, Page::default())
}

fn page_snapshot(
    store: &SqliteStore,
    info: &ConversationInfo,
    progress: Value,
    view: HistoryView,
    page: Page,
) -> RunResult<Value> {
    let managed = view != HistoryView::Public;
    let (history, boundary, earlier) =
        store.read_chunk(info.id, Some(page.limit.unwrap_or(30)), page.before)?;
    let mut visible = visible_messages(&history, view);
    // 恢复仍使用原 Run 编号。执行中改由进度气泡展示，失败后旧的停止快照仍在。
    if let Some(active) = progress["turns"].get(0) {
        visible.retain(|item| item["stopped_run"] != active["id"]);
    }
    if view == HistoryView::ManagedPage && page.timeline {
        let mut traces =
            store.turn_traces(info.id, earlier.unwrap_or_default(), boundary.next_position)?;
        // 已提交的旧回合也能从工具调用前的公开正文恢复进度说明。
        let mut notes = HashMap::new();
        for turn in history.chunk_by(|_, next| {
            next.payload["role"] != "user" || next.payload.get("dogo_steer").is_some()
        }) {
            let progress: Vec<_> = turn
                .windows(2)
                .filter(|pair| pair[1].payload["type"] == "function_call")
                .filter_map(|pair| assistant_text(&pair[0].payload))
                .collect();
            if !progress.is_empty() {
                notes.insert(turn[0].position, progress);
            }
        }
        for turn in visible.chunk_by_mut(|_, next| next.get("question_position").is_none()) {
            let Some((question, rest)) = turn.split_first_mut() else {
                continue;
            };
            let Some(position) = question["question_position"].as_i64() else {
                continue;
            };
            let trace = match question["stopped_run"].as_i64() {
                Some(run) => store.turn_trace(info.id, run)?,
                None => traces.remove(&position),
            };
            if let Some(trace) = trace {
                question["trace_id"] = json!(trace.run);
                if let Some(previous) = trace.continued_from {
                    question["continued_from"] = json!(previous);
                }
                attach_discussions(store, trace.run, question, rest)?;
                let mut steps = trace.timeline;
                // 将命令输出放回对应的工具卡，保留没有步骤记录的旧命令。
                for step in steps.as_array_mut().into_iter().flatten() {
                    if step["name"] == crate::tools::RUN_COMMAND
                        && let Some(step_id) = step["id"].as_i64()
                        && let Some((command, raw)) =
                            store.managed_command(info.id, trace.run, step_id)?
                        && let Some(report) = crate::tools::command_report(&raw)
                    {
                        step["label"] = json!(command);
                        step["result"] = json!(report);
                    } else if step["name"] == crate::tools::RUN_COMMAND
                        && step["call"].is_string()
                        && let Some(command) = rest.iter_mut().find(|row| {
                            row["role"] == "command"
                                && row["call"] == step["call"]
                                && row["agent_id"] == step["agent_id"]
                        })
                    {
                        step["label"] = command["content"].take();
                        step["result"] = command["result"].take();
                        *command = Value::Null;
                    }
                }
                question["timeline"] = steps;
                question["review"] = trace.review;
                if let Some(public) = notes.remove(&position)
                    && public.len() > question["review"]["notes"].as_array().map_or(0, Vec::len)
                {
                    question["review"]["notes"] = json!(public);
                }
            }
        }
        // 未交付的提问不占用模型正文位置。多个暂停、失败可能落在同一位置，按受理顺序插入。
        let mut pending =
            store.failed_questions(info.id, earlier.unwrap_or_default(), page.before)?;
        pending.extend(store.paused_questions(
            info.id,
            earlier.unwrap_or_default(),
            page.before,
        )?);
        pending.sort_by_key(|(pos, row)| (*pos, row["trace_id"].as_i64()));
        for (pos, mut row) in pending {
            let run = row["trace_id"].as_i64().unwrap();
            let Some(trace) = store.turn_trace(info.id, run)? else {
                continue;
            };
            let paused = row["status"] == "paused";
            if !paused {
                row["id"] = json!(format!("f:{run}"));
            }
            if let Some(previous) = trace.continued_from {
                row["continued_from"] = json!(previous);
            }
            row["review"] = trace.review;
            row["timeline"] = trace.timeline;
            row["retryable"] = json!(store.resume_payload(info.id, run)?.is_some());
            if paused {
                row["paused_turn"]["can_resume"] = row["retryable"].clone();
            }
            let index = visible
                .iter()
                .position(|v| v["question_position"].as_i64().is_some_and(|p| p >= pos))
                .unwrap_or(visible.len());
            let mut guidance: Vec<_> = store.steering(run)?.into_iter().enumerate().map(|(offset,(message,images))|
                json!({"id":format!("g:{run}:{offset}"),"role":"user","content":message,"images":images,"steering":"submitted"})
            ).collect();
            if paused {
                attach_discussions(store, run, &mut row["paused_turn"], &mut guidance)?;
            } else {
                attach_discussions(store, run, &mut row, &mut guidance)?;
            }
            visible.splice(index..index, std::iter::once(row).chain(guidance));
        }
    }
    visible.retain(|row| !row.is_null());
    for row in &mut visible {
        if row["role"] == "command"
            && let Some(fields) = row.as_object_mut()
        {
            fields.remove("call");
        }
    }
    let mut data = json!({
        "conversation": info, "messages": visible, "progress": progress
    });
    if view == HistoryView::ManagedPage && page.timeline && page.before.is_none() {
        data["notifications"] = json!(store.deliveries(Some(info.id), None, None)?);
    }
    if let Some(before) = earlier {
        data["earlier"] = json!(before);
    }
    if view == HistoryView::ManagedPage && page.before.is_none() {
        data["latest_task"] = store.latest_task(info.id)?.unwrap_or_default();
    }
    data["progress"] = store.add_progress(info.id, data["progress"].take(), managed)?;
    if view == HistoryView::ManagedPage
        && page.before.is_none()
        && data["progress"]["turns"]
            .as_array()
            .is_some_and(Vec::is_empty)
        && let Some(mut paused) = store.paused_turn(info.id)?
    {
        if let Some(run) = paused["id"].as_i64() {
            attach_discussions(store, run, &mut paused, &mut [])?;
        }
        paused["task"] = data["latest_task"].clone();
        data["paused"] = paused;
    }
    Ok(data)
}

/// 不改写既有消息位置或分支锚点。讨论只附在对应任务，调度增量与用户直接引导区分来源。
fn attach_discussions(
    store: &SqliteStore,
    run: i64,
    question: &mut Value,
    rest: &mut [Value],
) -> RunResult<()> {
    let items = store.discussions(run)?;
    if !items.is_empty() {
        for (i, row) in rest
            .iter_mut()
            .filter(|m| m["steering"].is_string())
            .enumerate()
        {
            if let Some(item) = items
                .iter()
                .find(|d| d["ordinal"].as_u64() == Some(i as u64 + 1))
            {
                row["discussion_id"] = item["id"].clone();
            }
        }
        question["discussions"] = Value::Array(items);
    }
    Ok(())
}

pub(super) fn public_messages(history: &[AttributedMessage]) -> Vec<Value> {
    visible_messages(history, HistoryView::Public)
}

/// 一次模型回复可以同时带正文和工具调用。界面只展示本轮最后一次工具结果之后的答复。
/// 原始记录仍留给历史回放。调用编号仅在同一回合中配对。
fn visible_messages(history: &[AttributedMessage], view: HistoryView) -> Vec<Value> {
    let mut visible = Vec::new();
    // 同一存储位置可能被 restore_item 展开为多条记录；序号按原始记录计数，与分页和视图裁剪无关。
    let mut ordinals = HashMap::<i64, usize>::new();
    for turn in history.chunk_by(|_, next| {
        next.payload["role"] != "user" || next.payload.get("dogo_steer").is_some()
    }) {
        let start = turn
            .iter()
            .rposition(|row| row.payload["type"] == "function_call_output")
            .map_or(0, |index| index + 1);
        let mut commands = HashMap::new();
        for (index, record) in turn.iter().enumerate() {
            let ordinal = ordinals.entry(record.position).or_insert(0);
            let current_ordinal = *ordinal;
            *ordinal += 1;
            if index < start && record.payload["role"] == "assistant" {
                continue;
            }
            if let Some(mut message) = visible_message(record, view, &mut commands) {
                message["id"] = json!(format!("m:{}:{}", record.position, current_ordinal));
                visible.push(message);
            }
        }
    }
    visible
}

fn visible_message(
    record: &AttributedMessage,
    view: HistoryView,
    commands: &mut HashMap<String, String>,
) -> Option<Value> {
    let item = &record.payload;
    if view == HistoryView::ManagedPage {
        match item["type"].as_str() {
            Some("function_call") if item["name"] == crate::tools::RUN_COMMAND => {
                let args: Value = serde_json::from_str(item["arguments"].as_str()?).ok()?;
                commands.insert(
                    item["call_id"].as_str()?.to_owned(),
                    args["command"].as_str()?.to_owned(),
                );
                return None;
            }
            Some("function_call_output") => {
                let command = commands.remove(item["call_id"].as_str()?)?;
                let result = crate::tools::command_report(item["output"].as_str()?)?;
                return Some(json!({
                    "role": "command", "call":item["call_id"], "content": command, "agent_id": record.agent_id, "result": result
                }));
            }
            _ => {}
        }
    }
    let role = item["role"].as_str()?;
    let content = match role {
        "user" => item["content"].as_str()?.to_owned(),
        "assistant" if record.stopped_run.is_some() => item["content"].as_str()?.to_owned(),
        "assistant" => assistant_text(item)?,
        _ => return None,
    };
    let mut message = json!({"role":role,"content":content,"agent_id":record.agent_id});
    if role == "user"
        && let Some(images) = item.get("dogo_images")
    {
        message["images"] = images.clone();
    }
    if view == HistoryView::ManagedPage && role == "user" && item.get("dogo_steer").is_none() {
        message["question_position"] = json!(record.position);
    }
    if let Some(run) = record.stopped_run {
        message["stopped_run"] = json!(run);
        if role == "assistant" {
            message["status"] = json!("cancelled");
        }
    }
    if role == "user" && item.get("dogo_steer").is_some() {
        message["steering"] = json!(if item["pending"] == true {
            "unapplied"
        } else {
            "applied"
        });
    }
    Some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_output_is_only_visible_on_a_managed_page() {
        let history=[
            json!({"role":"user","content":"验证"}),
            json!({"type":"message","role":"assistant","content":"准备执行"}),
            json!({"type":"function_call","name":"run_command","arguments":json!({"command":"pwd"}).to_string(),"call_id":"x"}),
            json!({"type":"function_call_output","output":json!({"stdout":"private-path"}).to_string(),"call_id":"x"}),
            json!({"type":"message","role":"assistant","content":"已验证"}),
        ].into_iter().enumerate().map(|(i,payload)|AttributedMessage{position:i as i64,agent_id:1,payload,scope:None,stopped_run:None}).collect::<Vec<_>>();
        for view in [HistoryView::Public, HistoryView::ManagedReply] {
            let messages = visible_messages(&history, view);
            assert_eq!(messages.len(), 2);
            assert!(messages[0].get("collaboration").is_none());
            assert_eq!(messages[1]["content"], "已验证");
            assert!(!json!(messages).to_string().contains("private-path"));
        }
        let messages = visible_messages(&history, HistoryView::ManagedPage);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"], "pwd");
        assert_eq!(messages[1]["result"]["stdout"], "private-path");
        assert_eq!(messages[2]["content"], "已验证");
        let ids = messages
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["m:0:0", "m:3:0", "m:4:0"]);
    }

    #[test]
    fn message_ids_are_unique_per_position_and_stable_across_pages() {
        let history = [
            (0, json!({"role":"user","content":"第一条"})),
            (0, json!({"role":"user","content":"同位置展开"})),
            (1, json!({"role":"user","content":"第二条"})),
            (2, json!({"role":"user","content":"第三条"})),
        ]
        .into_iter()
        .map(|(position, payload)| AttributedMessage {
            position,
            agent_id: 1,
            payload,
            scope: None,
            stopped_run: None,
        })
        .collect::<Vec<_>>();
        let full = visible_messages(&history, HistoryView::Public);
        assert_eq!(full[0]["id"], "m:0:0");
        assert_eq!(full[1]["id"], "m:0:1");
        let tail = visible_messages(&history[2..], HistoryView::Public);
        assert_eq!(tail[0]["id"], full[2]["id"]);
        assert_eq!(tail[1]["id"], full[3]["id"]);
    }
}
