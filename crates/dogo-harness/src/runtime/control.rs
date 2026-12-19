//! 与受理、写回互斥的修改，以及暂停、取消和节点干预。
use super::{RunError, RunResult, RunService};
use crate::events::{RunActor, RunEventKind, RunStatus};
use serde_json::Value;
use std::sync::Arc;

impl RunService {
    pub fn select_changes(
        &self,
        chat: i64,
        run: i64,
        picks: &[crate::store::Pick],
    ) -> RunResult<usize> {
        self.with_queues(|queues| {
            let updated = self
                .store
                .select_changes(chat, run, picks)
                .map_err(RunError::conflict)?;
            if updated > 0 {
                self.notify_changed_in(queues, chat, run);
            }
            Ok(updated)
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
            work.observation.transition(
                RunStatus::Pausing,
                RunEventKind::Pausing,
                Some(RunActor::new(work.agent_id, false, None)),
            );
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
