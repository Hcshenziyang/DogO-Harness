//! 与受理、写回互斥的修改，以及暂停、取消和节点干预。
use super::{RunError, RunResult, RunService};
use crate::agent::Policy;
use crate::conversation::ConversationInfo;
use crate::store::GraphAction;
use serde_json::Value;
use std::sync::Arc;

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
            Ok(self.store.update_conversation(id, title, agent)?)
        })
    }

    pub fn select_changes(
        &self,
        chat: i64,
        run: i64,
        picks: &[crate::store::Pick],
    ) -> RunResult<usize> {
        self.with_queues(|_| {
            self.store
                .select_changes(chat, run, picks)
                .map_err(RunError::conflict)
        })
    }

    pub fn graph_action(&self, chat: i64, run: i64, input: GraphAction) -> RunResult<Value> {
        tokio::task::block_in_place(|| {
            let s = &self.store;
            if let Some(stage) = &input.stage {
                let lead = s
                    .run_agent(chat, run)?
                    .ok_or_else(|| RunError::Missing("无此任务".into()))?;
                let agent = s.agent(lead)?;
                let prefs = &agent.settings.preferences;
                prefs.validate_stage(stage).map_err(RunError::invalid)?;
                if stage.agent_id.is_some_and(|id| {
                    id == lead
                        || !s
                            .agent(id)
                            .is_ok_and(|a| prefs.permits_target(id, &a.settings.model))
                }) {
                    return Err(RunError::invalid("助手未授权或任务内容不合法"));
                }
            }
            if !s.graph_action(chat, run, input)? {
                return Err(RunError::conflict("任务状态已变化或依赖无效，请刷新后核对"));
            }

            Ok(s.graph_view(chat, run)?)
        })
    }
    pub fn cancel(self: &Arc<Self>, chat: i64, run: i64) -> RunResult<()> {
        self.with_queues(|q| {
            q.cancel(chat, run, |active| {
                self.set_run_status(run, if active { "stopping" } else { "cancelled" }, None)?;
                Ok(())
            })
        })?;
        self.dispatch();
        Ok(())
    }

    pub fn pause(&self, chat: i64, run: i64) -> RunResult<()> {
        self.with_queues(|q| {
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("没有正在执行的任务"))?;
            if !self.store.pause(chat, run)? {
                return Err(RunError::conflict("没有正在执行的任务"));
            }
            work.steering.close();
            Ok(())
        })
    }

    pub fn decide(
        &self,
        chat: i64,
        run: i64,
        command: u64,
        allow: bool,
        scope: &str,
    ) -> RunResult<()> {
        if !matches!(scope, "once" | "task" | "session" | "workspace") {
            return Err(RunError::invalid("无效的审批范围"));
        }
        if !self.with_queues(|q| q.decide(chat, run, command, allow, scope)) {
            return Err(RunError::conflict("审批已处理、范围不符或已失效"));
        }
        Ok(())
    }

    pub fn delete_conversation(&self, chat: i64) -> RunResult<()> {
        self.with_queues(|q| {
            if q.contains(chat) {
                return Err(RunError::conflict("请先结束当前会话的待处理回合"));
            }
            self.store.delete(chat)?;
            q.clear_failure(chat);
            Ok(())
        })
    }

    pub fn change_provider(
        &self,
        provider: crate::config::Provider,
        delete: bool,
    ) -> RunResult<Value> {
        self.with_queues(|q| {
            if !q.idle() {
                return Err(RunError::conflict("请等待当前任务完成后修改模型连接"));
            }
            self.model
                .catalog
                .write()
                .unwrap()
                .update(provider, delete)
                .map_err(RunError::invalid)
        })
    }
}
