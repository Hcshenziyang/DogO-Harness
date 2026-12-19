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

    pub fn delete_conversation(&self, chat: i64) -> RunResult<()> {
        self.with_queues(|q| {
            if q.contains(chat) {
                return Err(RunError::conflict("请先结束当前会话的待处理回合"));
            }
            self.store.delete(chat)?;
            q.clear_failure(chat);
            self.notify_conversation(chat);
            Ok(())
        })
    }
}
