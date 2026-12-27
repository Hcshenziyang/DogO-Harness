//! 宿主为插件绑定来源。只返回普通会话里的公开文字，附属记录不进入聊天历史。
use super::history::public_messages;
use crate::runtime::{RunError, RunResult, RunService};
use dogo_storage::SessionRecord;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone)]
pub struct ConversationPort {
    pub(crate) runs: Arc<RunService>,
    pub(crate) source: &'static str,
}

impl RunService {
    pub fn conversation_port(self: &Arc<Self>, source: &'static str) -> ConversationPort {
        ConversationPort {
            runs: self.clone(),
            source,
        }
    }
}

impl ConversationPort {
    pub(crate) fn check(&self, chat: i64) -> RunResult<()> {
        let info = self.runs.store.info(chat)?;
        if info.parent_conversation_id.is_some() || info.archived {
            return Err(RunError::conflict("请先切回可编辑的普通会话"));
        }
        Ok(())
    }

    /// 仅选已完成的正文，不输出图片、命令、过程记录、暂停快照或未应用的补充指令。
    pub fn recent_text(&self, chat: i64, limit: u32) -> RunResult<Vec<Value>> {
        self.check(chat)?;
        let (rows, _, _) = self.runs.store.read_chunk(chat, Some(limit), None)?;
        Ok(public_messages(&rows)
            .into_iter()
            .filter_map(|item| {
                let text = item["content"].as_str()?;
                if item.get("stopped_run").is_some()
                    || item.get("steering").is_some()
                    || text.trim().is_empty()
                {
                    return None;
                }
                Some(json!({"id":item["id"], "role":item["role"], "content":text}))
            })
            .collect())
    }

    pub fn records(&self, chat: i64) -> RunResult<Vec<Value>> {
        self.check(chat)?;
        Ok(self.runs.store.session_records(chat, self.source)?)
    }

    pub fn record(&self, chat: i64, key: &str) -> RunResult<SessionRecord> {
        self.check(chat)?;
        self.runs
            .store
            .session_record(chat, self.source, key)?
            .ok_or_else(|| RunError::Missing("此会话没有对应记录".into()))
    }

    pub fn save_record(
        &self,
        chat: i64,
        key: &str,
        title: &str,
        body: &str,
        version: i64,
    ) -> RunResult<i64> {
        self.check(chat)?;
        self.runs
            .store
            .save_session_record(chat, self.source, key, title, body, version)?
            .ok_or_else(|| RunError::conflict("记录已在另一窗口更新或会话已变更，请重新打开"))
    }
}
