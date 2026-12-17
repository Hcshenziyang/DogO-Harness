//! 提交时的同步回复、分页查询和事件推送复用同一份已提交历史与运行进度。
use super::{RunResult, RunService, queue::Revision};
use crate::{
    conversation::{AttributedMessage, ConversationInfo, assistant_text},
    store::SqliteStore,
};
use serde_json::{Value, json};
use std::collections::HashMap;

#[derive(serde::Deserialize, Default)]
pub struct Page {
    limit: Option<u32>,
    before: Option<i64>,
}

/// 管理端主动查询时可查看命令。同步聊天响应即使来自管理端也只返回协作摘要和消息。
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

    pub fn progress(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            self.store.info(id)?;
            Ok(self
                .store
                .add_progress(id, q.progress(id), self.managed())?)
        })
    }

    pub fn timeline(&self, id: i64) -> RunResult<Value> {
        self.with_queues(|q| {
            let progress = self
                .store
                .add_progress(id, q.progress(id), self.managed())?;
            Ok(json!({"progress":progress,"version":self.store.timeline_version(id)?}))
        })
    }

    pub fn revisions(&self) -> HashMap<i64, Revision> {
        self.with_queues(|q| q.revisions())
    }
}
/// 同步发送也要返回本轮的协作摘要。命令原文和执行进度仅供管理端主动查询。
pub(super) fn snapshot(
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
    let children = store.children(info.id)?;
    let mut data = json!({
        "conversation": info, "messages": visible, "progress": progress, "children": children
    });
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

/// 一次模型回复可以同时带正文和工具调用。界面只展示本轮最后一次工具结果之后的答复。
/// 原始记录仍留给历史回放。调用编号仅在同一回合中配对。
fn visible_messages(
    history: &[AttributedMessage],
    graphs: &HashMap<i64, Value>,
    view: HistoryView,
) -> Vec<Value> {
    let mut visible = Vec::new();
    for turn in history.chunk_by(|_, next| {
        next.payload["role"] != "user" || next.payload.get("dogo_steer").is_some()
    }) {
        let start = turn
            .iter()
            .rposition(|row| row.payload["type"] == "function_call_output")
            .map_or(0, |index| index + 1);
        let mut commands = HashMap::new();
        for (index, record) in turn.iter().enumerate() {
            if index < start && record.payload["role"] == "assistant" {
                continue;
            }
            if let Some(message) = visible_message(record, graphs, view, &mut commands) {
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
                    "role": "command", "content": command, "agent_id": record.agent_id, "result": result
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
    }
}
