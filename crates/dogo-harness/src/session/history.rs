//! 提交时的同步回复、分页查询和事件推送复用同一份已提交历史与运行进度。
//! 管理端业务展示暂随历史查询保留，避免本阶段改变既有响应结构和展示语义。
use super::{AttributedMessage, ConversationInfo, assistant_text};
use crate::{
    runtime::{RunError, RunResult, RunService},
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

/// 管理端主动查询时可查看命令。同步聊天响应即使来自管理端也只返回协作摘要和消息。
#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryView {
    Public,
    ManagedReply,
    ManagedPage,
}

impl RunService {
    /// 只按原始消息位置截取已完成的历史。提交新问题仍经过普通回合入口。
    pub fn fork_question(
        &self,
        id: i64,
        position: i64,
        original: &str,
        project: Option<i64>,
        agent: i64,
        branch: bool,
    ) -> RunResult<ConversationInfo> {
        self.with_queues(|queues| {
            if queues.contains(id) {
                return Err(RunError::conflict("请先结束当前会话的待处理回合"));
            }
            let source = self.store.info(id)?;
            if source.project_id != project || source.parent_conversation_id.is_some() {
                return Err(RunError::conflict(
                    "会话所属项目已改变或为子会话，请重新选择",
                ));
            }
            self.store.agent(agent).map_err(RunError::agent)?;
            let (history, _, _) =
                self.store
                    .read_chunk(id, None, Some(position.saturating_add(1)))?;
            let Some((question, prior)) = history.split_last() else {
                return Err(RunError::invalid("提问不存在"));
            };
            if question.position != position
                || question.payload["role"] != "user"
                || question.payload.get("dogo_steer").is_some()
                || question.payload["content"] != original
            {
                return Err(RunError::conflict("原提问已变化，请刷新会话"));
            }
            let prefix = public_messages(prior);
            Ok(self
                .store
                .fork_transcript(&source, agent, &prefix, branch)?)
        })
    }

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
/// 同步发送也要返回本轮的协作摘要。命令原文和执行进度仅供管理端主动查询。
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
    let (history, boundary, earlier) = store.read_chunk(info.id, page.limit, page.before)?;
    let mut graphs =
        store.conversation_graphs(info.id, earlier.unwrap_or_default(), boundary.next_position)?;
    if !managed {
        graphs.values_mut().for_each(SqliteStore::counts_only);
    }
    let mut visible = visible_messages(&history, &graphs, view);
    // 恢复仍使用原 Run 编号。执行中改由进度气泡展示，失败后旧的停止快照仍在。
    if let Some(active) = progress["turns"].get(0) {
        visible.retain(|item| item["stopped_run"] != active["id"]);
    }
    if view == HistoryView::ManagedPage && page.timeline {
        let runs = store.turn_runs(info.id, earlier.unwrap_or_default(), boundary.next_position)?;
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
            if let Some(run) = question["stopped_run"]
                .as_i64()
                .or_else(|| runs.get(&position).copied())
            {
                question["trace_id"] = json!(run);
                let mut steps = store.timeline(info.id, run)?;
                // 将命令输出放回对应的工具卡，保留没有步骤记录的旧命令。
                for step in steps.as_array_mut().into_iter().flatten() {
                    if step["name"] == crate::tools::RUN_COMMAND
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
                question["review"] = store.turn_review(run)?;
                if let Some(public) = notes.remove(&position)
                    && public.len() > question["review"]["notes"].as_array().map_or(0, Vec::len)
                {
                    question["review"]["notes"] = json!(public);
                }
            }
        }
        // 失败记录不占用模型历史中的位置，同一位置可能连续失败多次。
        let failed = store.failed_questions(info.id, earlier.unwrap_or_default(), page.before)?;
        for (pos, mut row) in failed {
            let run = row["trace_id"].as_i64().unwrap();
            row["id"] = json!(format!("f:{run}"));
            row["review"] = store.turn_review(run)?;
            row["timeline"] = store.timeline(info.id, run)?;
            row["retryable"] = json!(store.resume_payload(info.id, run)?.is_some());
            let index = visible
                .iter()
                .position(|v| v["question_position"].as_i64().is_some_and(|p| p >= pos))
                .unwrap_or(visible.len());
            let guidance = store.steering(run)?;
            visible.insert(index, row);
            for (offset, (message, images)) in guidance.into_iter().enumerate() {
                visible.insert(
                    index + 1 + offset,
                    json!({"id":format!("g:{run}:{offset}"),"role":"user","content":message,"images":images,"steering":"submitted"}),
                );
            }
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
    let children = store.children(info.id)?;
    let mut data = json!({
        "conversation": info, "messages": visible, "progress": progress, "children": children
    });
    if view == HistoryView::ManagedPage && page.timeline && page.before.is_none() {
        data["notifications"] = json!(store.deliveries(Some(info.id), None, None)?);
    }
    if !children.is_empty() {
        let names = store.child_workers(info.id)?;
        for (child, view) in children
            .iter()
            .zip(data["children"].as_array_mut().unwrap())
        {
            if let Some(worker) = names.get(&child.id) {
                view["worker_name"] = json!(worker);
            }
        }
    }
    if let Some(before) = earlier {
        data["earlier"] = json!(before);
    }
    data["progress"] = store.add_progress(info.id, data["progress"].take(), managed)?;
    if view == HistoryView::ManagedPage
        && page.before.is_none()
        && data["progress"]["turns"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        let Some(recovery) = store.graph_progress(info.id, None)? else {
            if let Some(paused) = store.paused_turn(info.id)? {
                data["paused"] = paused;
            }
            return Ok(data);
        };
        // 已停止的协作原文在时间线上已有一份，只挂回同一张协作卡。
        if let Some(question) = data["messages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|item| {
                item["role"] == "user"
                    && item["stopped_run"] == recovery["id"]
                    && item.get("steering").is_none()
            })
        {
            question["collaboration"] = recovery;
        } else if recovery["status"] != "cancelled" {
            data["recovery"] = recovery;
        }
    }
    Ok(data)
}

pub(super) fn public_messages(history: &[AttributedMessage]) -> Vec<Value> {
    visible_messages(history, &HashMap::new(), HistoryView::Public)
}

/// 一次模型回复可以同时带正文和工具调用。界面只展示本轮最后一次工具结果之后的答复。
/// 原始记录仍留给历史回放。调用编号仅在同一回合中配对。
fn visible_messages(
    history: &[AttributedMessage],
    graphs: &HashMap<i64, Value>,
    view: HistoryView,
) -> Vec<Value> {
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
            if let Some(mut message) = visible_message(record, graphs, view, &mut commands) {
                message["id"] = json!(format!("m:{}:{}", record.position, current_ordinal));
                visible.push(message);
            }
        }
    }
    visible
}

fn visible_message(
    record: &AttributedMessage,
    graphs: &HashMap<i64, Value>,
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
    if role == "user"
        && let Some(summary) = graphs.get(&record.position)
    {
        message["collaboration"] = summary.clone();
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
        let graphs = HashMap::from([(0, json!({"run_id":5}))]);
        for view in [HistoryView::Public, HistoryView::ManagedReply] {
            let messages = visible_messages(&history, &graphs, view);
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[0]["collaboration"]["run_id"], 5);
            assert_eq!(messages[1]["content"], "已验证");
            assert!(!json!(messages).to_string().contains("private-path"));
        }
        let messages = visible_messages(&history, &graphs, HistoryView::ManagedPage);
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
        let full = visible_messages(&history, &HashMap::new(), HistoryView::Public);
        assert_eq!(full[0]["id"], "m:0:0");
        assert_eq!(full[1]["id"], "m:0:1");
        let tail = visible_messages(&history[2..], &HashMap::new(), HistoryView::Public);
        assert_eq!(tail[0]["id"], full[2]["id"]);
        assert_eq!(tail[1]["id"], full[3]["id"]);
    }
}
