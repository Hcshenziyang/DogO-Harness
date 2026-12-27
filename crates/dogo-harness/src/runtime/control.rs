//! 与受理、写回互斥的修改，以及暂停、取消和节点干预。
use super::{RunError, RunResult, RunService};
use crate::config::DiscoveredCapabilities;
use crate::events::{RunActor, RunEventKind, RunStatus};
use serde_json::Value;
use std::collections::BTreeMap;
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
            if let Some(cancel) = q.assisting.get(&(chat, run)) {
                cancel.cancel();
                return Ok(());
            }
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
            if let Some(gate) = &work.approvals {
                gate.window.close();
            }
            work.observation.transition(
                RunStatus::Pausing,
                RunEventKind::Pausing,
                Some(RunActor::new(work.agent_id, false, None)),
            );
            Ok(())
        })
    }

    /// 由本机桌面进程领取操作。领取前再次检查助手权限，旧步骤不能重放。
    pub fn window_reply(
        &self,
        chat: i64,
        run: i64,
        step: i64,
        action: &str,
        text: &str,
        frame: Option<String>,
    ) -> RunResult<serde_json::Value> {
        self.with_queues(|q| {
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("回合已结束"))?;
            if self.local
                && let Some(gate) = work.approvals.as_ref()
                && let Some(response) = gate.window.reply(step, action, text, frame, &self.store)
            {
                return Ok(response);
            }
            Err(RunError::conflict("窗口操作已失效、已处理或权限已撤销"))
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

    /// 执行中切换本轮权限。下一步立刻按新模式取快照；已在等待审批的操作保持原样。
    /// 提交时没有选模式的任务沿用助手授权规则，不能在这里凭空设定。
    pub fn set_permission_mode(
        &self,
        chat: i64,
        run: i64,
        mode: crate::tools::PermissionMode,
    ) -> RunResult<()> {
        if !self.local {
            return Err(RunError::invalid("权限模式仅允许本地桌面端设置"));
        }
        if self.store.task_spec(run)?.is_some() {
            return Err(RunError::conflict(
                "受限任务不可切换权限；请在来源页面重新确认",
            ));
        }
        self.with_queues(|q| {
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("该回合已结束或尚未开始"))?;
            let live = work
                .permission_mode
                .as_ref()
                .ok_or_else(|| RunError::invalid("该回合提交时未设置权限模式"))?;
            live.set(mode);
            work.observation.publish(
                Some(RunActor::new(work.agent_id, false, None)),
                RunEventKind::StateChanged,
            );
            Ok(())
        })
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
            let (view, caps) = {
                let mut catalog = self.model.catalog.write().unwrap();
                let view = catalog
                    .update(provider, delete)
                    .map_err(RunError::invalid)?;
                (view, catalog.stored_capabilities())
            };
            self.model.refresh_capabilities(&caps);
            Ok(view)
        })
    }

    pub fn save_capability_config(
        &self,
        content: &str,
        original: Option<&str>,
    ) -> RunResult<Value> {
        self.with_queues(|q| {
            if !q.idle() {
                return Err(RunError::conflict("请等待当前任务完成后保存模型能力"));
            }
            self.model
                .save_capability_config(content, original)
                .map_err(RunError::invalid)
        })
    }

    pub fn reload_capability_config(&self) -> RunResult<Value> {
        self.with_queues(|q| {
            if !q.idle() {
                return Err(RunError::conflict("请等待当前任务完成后重载模型能力"));
            }
            self.model
                .reload_capability_config()
                .map_err(RunError::invalid)
        })
    }

    /// 把「读取模型列表」发现的能力写入连接目录并立即生效。
    pub fn save_discovered(
        &self,
        provider: &str,
        caps: BTreeMap<String, DiscoveredCapabilities>,
    ) -> RunResult<()> {
        self.with_queues(|q| {
            if !q.idle() {
                return Err(RunError::conflict("请等待当前任务完成后更新模型能力"));
            }
            let stored = {
                let mut catalog = self.model.catalog.write().unwrap();
                catalog
                    .save_capabilities(provider, caps)
                    .map_err(RunError::invalid)?;
                catalog.stored_capabilities()
            };
            self.model.refresh_capabilities(&stored);
            Ok(())
        })
    }
}
