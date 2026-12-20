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
        // 只限制人工选择，候选隔离和自动发布仍遵循任务原有的写回策略。
        if !self.change_selection {
            return Err(RunError::invalid(
                "功能 change_review 已关闭，请启用后重启服务",
            ));
        }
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

    /// 备份或退出恢复前检查全部窗口的队列和后台进程。
    pub fn with_maintenance<T>(
        &self,
        restoring: bool,
        operation: impl FnOnce() -> T,
    ) -> RunResult<T> {
        self.with_queues(|q| {
            if q.restoring || !q.idle() || self.tools.sessions.has_live_process(None, None) {
                return Err(RunError::conflict("请先结束所有待处理回合和后台进程"));
            }
            // 恢复后进程必须退出，停止插件前禁止定时任务抢先入队。
            q.restoring = restoring;
            Ok(operation())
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
