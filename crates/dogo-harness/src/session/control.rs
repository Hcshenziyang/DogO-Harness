//! 会话元数据和删除操作与运行队列互斥，不改变会话历史格式。
use super::ConversationInfo;
use crate::runtime::{RunError, RunResult, RunService};

impl RunService {
    pub fn update_conversation(
        &self,
        id: i64,
        title: Option<&str>,
        agent: Option<i64>,
    ) -> RunResult<ConversationInfo> {
        self.with_queues(|_| {
            if let Some(agent) = agent {
                self.store.agent(agent).map_err(RunError::agent)?;
            }
            let info = self.store.update_conversation(id, title, agent)?;
            self.notify_conversation(id);
            Ok(info)
        })
    }

    pub fn organize_chat(
        &self,
        id: i64,
        project: Option<Option<i64>>,
        pinned: Option<bool>,
        archived: Option<bool>,
    ) -> RunResult<ConversationInfo> {
        self.with_queues(|q| {
            if (project.is_some() || archived == Some(true)) && q.contains(id) {
                return Err(RunError::conflict("请先结束当前会话的待处理回合"));
            }
            if let Some(Some(target)) = project {
                self.store.project(target).map_err(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => {
                        RunError::Missing("目标项目不存在".into())
                    }
                    other => other.into(),
                })?;
            }
            let info = self
                .store
                .organize_chat(id, project, pinned, archived)?
                .ok_or_else(|| RunError::conflict("请先结束会话任务并取消运行计划"))?;
            if project.is_some() {
                q.clear_failure(id);
            }
            self.notify_conversation(id);
            Ok(info)
        })
    }

    pub fn export_markdown(&self, id: i64) -> RunResult<String> {
        let info = self.store.info(id)?;
        let (history, _) = self.store.read_messages(id)?;
        let mut names = self.store.deleted_agent_names()?;
        names.extend(self.store.agents()?.into_iter().map(|a| (a.id, a.name)));
        Ok(markdown(&info.title, &history, &names))
    }

    pub fn delete_conversation(&self, chat: i64) -> RunResult<()> {
        self.with_queues(|q| {
            if q.contains(chat) || self.store.has_active_plan(chat)? {
                return Err(RunError::conflict("请先结束当前会话的待处理回合"));
            }
            self.store.delete(chat)?;
            q.clear_failure(chat);
            self.notify_conversation(chat);
            Ok(())
        })
    }
}

fn markdown(
    title: &str,
    history: &[super::AttributedMessage],
    names: &std::collections::BTreeMap<i64, String>,
) -> String {
    use std::fmt::Write;
    let mut doc = format!("# {}\n", title.replace(['\r', '\n'], " "));
    for message in super::history::public_messages(history) {
        let Some(text) = message["content"].as_str() else {
            continue;
        };
        let label = match message["role"].as_str() {
            Some("user") => match message["steering"].as_str() {
                Some("unapplied") => "补充指令（未执行）".into(),
                Some(_) => "补充指令".into(),
                None => "用户".into(),
            },
            Some("assistant") => {
                let mut name = message["agent_id"]
                    .as_i64()
                    .and_then(|id| names.get(&id))
                    .map_or_else(
                        || "助手".to_string(),
                        |name| format!("助手 · {}", name.replace(['\r', '\n'], " ")),
                    );
                if message["status"] == "cancelled" {
                    name.push_str("（已停止）");
                }
                name
            }
            _ => continue,
        };
        writeln!(doc, "\n## {label}\n\n{text}").unwrap();
    }
    doc
}

#[cfg(test)]
mod tests {
    use super::markdown;
    use crate::agent::HistoryMode;
    use crate::session::{AttributedMessage, Conversation};
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn markdown_and_cross_scope_history_exclude_hidden_tool_content() {
        let history = || {
            vec![
            json!({"type":"message","role":"user","content":"问题"}),
            json!({"type":"message","role":"assistant","content":"private prelude"}),
            json!({"type":"function_call","name":"run_command","arguments":"private command"}),
            json!({"type":"function_call_output","output":"private output"}),
            json!({"type":"reasoning","summary":"private reasoning"}),
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"公开回复"},{"type":"hidden","text":"private"}]}),
        ].into_iter().enumerate().map(|(i,payload)| AttributedMessage {
            agent_id:1, position:i as i64, payload, scope:Some("old".into()),stopped_run:None,
        }).collect::<Vec<_>>()
        };
        let doc = markdown("会话", &history(), &[(1, "甲".to_string())].into());
        assert_eq!(
            doc,
            "# 会话\n\n## 用户\n\n问题\n\n## 助手 · 甲\n\n公开回复\n"
        );
        let store = dogo_storage::SqliteStore::open(Path::new(":memory:"), "test").unwrap();
        let visible =
            Conversation::for_executor(&store, history(), 1, "new", HistoryMode::Same).unwrap();
        let same =
            Conversation::for_executor(&store, history(), 1, "old", HistoryMode::Same).unwrap();
        assert_eq!(
            same.messages(),
            history()
                .into_iter()
                .map(|row| row.payload)
                .collect::<Vec<_>>()
        );
        assert_eq!(visible.messages().len(), 2);
        assert_eq!(visible.messages()[1]["content"], "公开回复");
    }
}
