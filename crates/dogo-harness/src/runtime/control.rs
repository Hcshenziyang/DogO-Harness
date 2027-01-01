//! 与受理、写回互斥的修改，以及暂停、取消和节点干预。
use super::{RunError, RunResult, RunService, TurnQueues};
use crate::config::DiscoveredCapabilities;
use crate::events::{RunActor, RunEventKind, RunStatus};
use crate::tools::PermissionMode;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

impl RunService {
    /// 修改历史授权与复盘写回使用同一把锁；正在发送的后台请求也随授权撤销。
    pub fn update_agent_settings(
        &self,
        id: i64,
        revision: i64,
        settings: &crate::agent::AgentSettings,
    ) -> rusqlite::Result<Option<crate::agent::Agent>> {
        self.with_queues(|q| {
            let previous = self.store.agent(id)?.settings;
            let agent = self.store.update_agent(id, revision, settings)?;
            if agent.is_some() {
                if previous.preferences.history_mode != settings.preferences.history_mode {
                    self.revoke_reviews(q, None);
                } else if previous.model != settings.model {
                    self.revoke_default_reviews(q, id);
                }
            }
            Ok(agent)
        })
    }

    pub fn select_changes(
        &self,
        chat: i64,
        run: i64,
        picks: &[crate::store::Pick],
    ) -> RunResult<usize> {
        // 分支的人工变更选择由桌面构建开关控制。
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
            work.steering.request_pause();
            if let Some(gate) = &work.approvals {
                gate.window.close();
            }
            work.observation.transition(
                RunStatus::Pausing,
                RunEventKind::Pausing,
                Some(RunActor::new(work.agent_id)),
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

    /// 与入队、启动和恢复共用队列锁。全部断点保存成功后再切换共享信号。
    pub(super) fn apply_live_modes(
        &self,
        queue: &TurnQueues,
        running: Option<i64>,
        mut desired: impl FnMut(i64, i64, Option<PermissionMode>) -> RunResult<Option<PermissionMode>>,
    ) -> RunResult<()> {
        let mut changes = Vec::new();
        let mut updates = Vec::new();
        for (chat, work) in queue.permission_targets() {
            let old = work.permission_mode.current();
            if let Some(next) = desired(chat, work.run_id, old)?
                && (old != Some(next) || running == Some(work.run_id))
            {
                changes.push((chat, work.run_id, next.as_str()));
                updates.push((work, next));
            }
        }
        if changes.is_empty() && running.is_none() {
            return Ok(());
        }
        if !self.store.apply_live_permissions(&changes, running)? {
            return Err(RunError::conflict("任务已停止或会话已变更"));
        }
        for (work, mode) in updates {
            work.permission_mode.set(mode);
            work.observation.publish(
                Some(RunActor::new(work.agent_id)),
                RunEventKind::StateChanged,
            );
        }
        Ok(())
    }

    /// 用户可以显式调整当前运行。同一会话已提交的其余任务只继承降权。
    pub fn set_permission_mode(&self, chat: i64, run: i64, mode: PermissionMode) -> RunResult<()> {
        if !self.local {
            return Err(RunError::invalid("权限模式仅允许本地桌面端设置"));
        }
        self.with_queues(|q| {
            let work = q
                .running(chat, run)
                .ok_or_else(|| RunError::conflict("该回合已结束或尚未开始"))?;
            let live = work.permission_mode.current();
            if self.store.delivery_origin(run)?.is_some()
                && mode
                    > self
                        .automatic_mode(Some(chat))
                        .min(live.unwrap_or(PermissionMode::ReadOnly))
            {
                return Err(RunError::conflict(
                    "自动任务只能在当前上限和会话、全局权限范围内收紧",
                ));
            }
            let tighten = live.map_or(mode <= PermissionMode::Manual, |m| mode < m)
                || self.default_mode(chat).is_some_and(|m| mode < m);
            self.apply_live_modes(q, Some(run), |id, target, old| {
                Ok(if target == run {
                    Some(mode)
                } else if id == chat && tighten {
                    mode.restrict(old)
                } else {
                    old
                })
            })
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
            q.idle_reviews.reset(self);
            q.restoring = restoring;
            Ok(operation())
        })
    }

    /// 与连接的新增、删除互斥。仅修改名额允许在任务运行时进行。
    pub fn update_model_concurrency(
        &self,
        settings: crate::llm::ConcurrencySettings,
    ) -> RunResult<Value> {
        self.with_queues(|_| {
            self.model
                .update_concurrency(settings)
                .map_err(RunError::invalid)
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
            q.idle_reviews.reset(self);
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
