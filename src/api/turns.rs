use super::{ApiError, ApiResult, api_error, database_error, history};
use crate::{
    conversation::Conversation,
    store::{SaveCheckpoint, SqliteStore},
    tools::{CommandGate, RunCancellation},
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

// ******************************** 内存中的回合状态 ********************************

/// 一条已受理的用户消息，通过 reply 把结果交给提交它的 HTTP 请求。
struct PendingTurn {
    id: i64,
    queued_at: Instant,
    project: i64,
    active: bool,
    work: TurnWork,
    reply: Option<oneshot::Sender<ApiResult>>,
}

/// 队首交给后台任务的用户输入和停止信号。
#[derive(Clone)]
pub(super) struct TurnWork {
    pub(super) run_id: i64,
    pub(super) workspace_id: Option<i64>,
    pub(super) inference: Option<super::Inference>,
    pub(super) workflow: Option<crate::agent::Workflow>,
    /// 入队时选定执行助手，真正执行到队首时读取该助手的配置。
    pub(super) agent_id: i64,
    pub(super) message: String,
    pub(super) cancel: Arc<RunCancellation>,
    pub(super) partial: Arc<Mutex<String>>,
    pub(super) commands: Option<Arc<CommandGate>>,
}

/// 留给刷新页面读取的失败记录，包含所属会话、失败时间、用户原文及错误。
struct FailedTurn {
    conversation_id: i64,
    at: Instant,
    detail: Value,
}

/// 按会话维护后台队列，在回合成功结束时把新增历史写入 SQLite。
pub(super) struct TurnQueues {
    /// 键是会话 ID。队首归当前后台任务，其余消息按受理顺序等待。
    active: HashMap<i64, VecDeque<PendingTurn>>,
    failures: VecDeque<FailedTurn>,
    limit: usize,
    pub(super) slots: usize,
    pub(super) rules: HashMap<i64, (usize, u8)>,
}

// ******************************** 入队、查询进度与完成回合 ********************************

impl TurnQueues {
    pub(super) fn revisions(&self) -> HashMap<i64, (i64, usize, usize, Option<Value>)> {
        self.active
            .iter()
            .map(|(&id, queue)| {
                let head = &queue[0];
                (
                    id,
                    (
                        head.id,
                        queue.len(),
                        head.work.partial.lock().unwrap().len(),
                        head.work.commands.as_ref().and_then(|c| c.progress()),
                    ),
                )
            })
            .collect()
    }
    pub(super) fn idle(&self) -> bool {
        self.active.is_empty()
    }
    /// 初始化所有会话共享的队列，并设置可同时受理的未完成回合总数。
    pub(super) fn new(limit: usize, slots: usize, rules: Vec<(i64, usize, u8)>) -> Self {
        Self {
            active: HashMap::new(),
            failures: VecDeque::new(),
            limit,
            slots,
            rules: rules.into_iter().map(|(p, s, t)| (p, (s, t))).collect(),
        }
    }

    /// 会话内串行。项目按槽位和优先级竞争，每等待半分钟提升一级以防饥饿。
    pub(super) fn claim(&mut self) -> Vec<(i64, TurnWork)> {
        let mut counts = HashMap::<i64, usize>::new();
        let mut free = self.slots;
        let mut candidates = vec![];
        for (&chat, q) in &self.active {
            let head = &q[0];
            if head.active {
                free = free.saturating_sub(1);
                *counts.entry(head.project).or_default() += 1;
            } else {
                let (slots, priority) = self
                    .rules
                    .get(&head.project)
                    .copied()
                    .unwrap_or((self.slots, 2));
                let score = priority as u64 + head.queued_at.elapsed().as_secs() / 30;
                candidates.push((std::cmp::Reverse(score), head.queued_at, chat, slots));
            }
        }
        candidates.sort();
        let mut ready = vec![];
        for (_, _, chat, slots) in candidates {
            if free == 0 {
                break;
            }
            let head = self.active.get_mut(&chat).unwrap().front_mut().unwrap();
            let count = counts.entry(head.project).or_default();
            if *count >= slots {
                continue;
            }
            *count += 1;
            free -= 1;
            head.active = true;
            ready.push((chat, head.work.clone()));
        }
        ready
    }

    /// 检查全局上限后将消息加到队尾。
    pub(super) fn enqueue(
        &mut self,
        resume: Option<(i64, super::Resume)>,
        id: i64,
        agent_id: i64,
        message: String,
        reply: Option<oneshot::Sender<ApiResult>>,
        commands: Option<Arc<CommandGate>>,
        workspace_id: Option<i64>,
        workflow: Option<crate::agent::Workflow>,
        inference: Option<super::Inference>,
        store: &SqliteStore,
        request: &Value,
    ) -> Result<i64, ApiError> {
        if self.active.values().map(VecDeque::len).sum::<usize>() >= self.limit {
            return Err(api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "服务繁忙，消息尚未入队，请稍后重试",
            ));
        }
        let project = store
            .info(id)
            .map_err(database_error)?
            .project_id
            .unwrap_or_default();
        let run_id = if let Some((run, options)) = resume {
            if self.active.contains_key(&id)
                || !store
                    .requeue(id, run, options.extra_steps, options.rework.as_ref())
                    .map_err(database_error)?
            {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "请等待当前会话空闲并检查任务状态",
                ));
            }
            run
        } else {
            store
                .create_run(id, agent_id, workspace_id, &message, request)
                .map_err(database_error)?
        };
        self.failures.retain(|f| f.conversation_id != id);
        let queue = self.active.entry(id).or_default();
        let work = TurnWork {
            run_id,
            workspace_id,
            workflow,
            inference,
            agent_id,
            message,
            cancel: Default::default(),
            partial: Default::default(),
            commands,
        };

        queue.push_back(PendingTurn {
            id: run_id,
            queued_at: Instant::now(),
            project,
            active: false,
            work,
            reply,
        });
        Ok(run_id)
    }

    /// 返回正在执行的队首、排队消息以及该会话最近五分钟内保留的失败记录，供多个页面轮询。
    pub(super) fn progress(&mut self, id: i64) -> Value {
        self.failures
            .retain(|f| f.at.elapsed() < Duration::from_secs(300));
        let turns: Vec<_> = self
            .active
            .get(&id)
            .into_iter()
            .flatten()
            .map(|turn| {
                let mut info = json!({
                    "id": turn.id, "agent_id": turn.work.agent_id, "message": turn.work.message,
                    "workspace_id": turn.work.workspace_id,
                    "workflow":turn.work.workflow.is_some(), "inference":turn.work.inference,
                    "status": if turn.work.cancel.is_cancelled() { "stopping" }
                        else if turn.active { "running" } else { "queued" }
                });
                if !turn.work.cancel.is_cancelled()
                    && let Some(command) = turn.work.commands.as_ref().and_then(|c| c.progress())
                {
                    info["command"] = command;
                }
                let partial = turn.work.partial.lock().unwrap();
                if !partial.is_empty() {
                    info["partial"] = json!(&*partial);
                }
                info
            })
            .collect();
        let failure = self.failures.iter().find(|f| f.conversation_id == id);
        json!({ "turns": turns, "last_failure": failure.map(|f| &f.detail) })
    }

    pub(super) fn decide(
        &self,
        id: i64,
        turn: i64,
        command: u64,
        allow: bool,
        scope: &str,
    ) -> bool {
        self.active
            .get(&id)
            .and_then(|queue| queue.front())
            .filter(|head| head.id == turn && !head.work.cancel.is_cancelled())
            .and_then(|head| head.work.commands.as_ref())
            .is_some_and(|gate| gate.decide(command, allow, scope))
    }

    pub(super) fn stop_all(&self) {
        for turn in self.active.values().flatten() {
            turn.work.cancel.cancel();
        }
    }

    /// 排队中的回合直接移除。正在运行的回合由原任务清理，再接着执行队列中的下一条。
    pub(super) fn cancel(
        &mut self,
        id: i64,
        turn_id: i64,
        store: &SqliteStore,
    ) -> Result<(), ApiError> {
        let finished = || api_error(StatusCode::NOT_FOUND, "该回合已结束");
        let queue = self.active.get_mut(&id).ok_or_else(finished)?;
        let index = queue
            .iter()
            .position(|turn| turn.id == turn_id)
            .ok_or_else(finished)?;
        store
            .set_run_status(
                turn_id,
                if queue[index].active {
                    "stopping"
                } else {
                    "cancelled"
                },
                None,
            )
            .map_err(database_error)?;
        if queue[index].active {
            queue[0].work.cancel.cancel();
        } else if let Some(reply) = queue.remove(index).and_then(|turn| turn.reply) {
            let _ = reply.send(Err(cancelled()));
        }
        if queue.is_empty() {
            self.active.remove(&id);
        }
        Ok(())
    }

    /// 检查活动回合并删除历史，在同一把锁内防止刚入队的消息丢失。
    pub(super) fn delete_conversation(
        &mut self,
        store: &SqliteStore,
        id: i64,
    ) -> Result<(), ApiError> {
        if self.active.contains_key(&id) {
            return Err(api_error(
                StatusCode::CONFLICT,
                "请先结束当前会话的待处理回合",
            ));
        }
        store.delete(id).map_err(database_error)?;
        self.failures.retain(|f| f.conversation_id != id);
        Ok(())
    }

    /// 结束队首回合，成功时提交历史，失败时保留原文和错误，再通知等待方。
    /// 整个操作在同一把锁内完成。队列为空时移除该会话。
    pub(super) fn finish(
        &mut self,
        store: &SqliteStore,
        id: i64,
        result: Result<
            (
                (Conversation, Option<crate::agent_loop::Publication>),
                SaveCheckpoint,
            ),
            ApiError,
        >,
        managed: bool,
    ) {
        let queue = self.active.get_mut(&id).unwrap();
        let turn = queue.pop_front().unwrap();
        if queue.is_empty() {
            self.active.remove(&id);
        }
        if turn.work.cancel.is_cancelled() {
            if let Err(error) = store.set_run_status(turn.id, "cancelled", None) {
                eprintln!("保存取消状态失败: {error}");
            }
            if let Some(reply) = turn.reply {
                let _ = reply.send(Err(cancelled()));
            }
            return;
        }
        let saved = result.and_then(|((completed, publish), checkpoint)| {
            let save = |changes: &[crate::tools::Delta], preview: bool| {
                store.save_turn(
                    &completed,
                    checkpoint,
                    turn.work.agent_id,
                    turn.id,
                    changes,
                    preview,
                )
            };
            match publish {
                None => save(&[], false).map_err(database_error),
                Some(publish) => publish
                    .commit(
                        store,
                        turn.work.agent_id,
                        turn.id,
                        &turn.work.cancel,
                        |changes, preview| save(changes, preview).map_err(|e| e.to_string()),
                    )
                    .map_err(|e| api_error(StatusCode::CONFLICT, e)),
            }
        });
        if let Err((_, body)) = &saved {
            if let Err(error) = store.set_run_status(
                turn.id,
                if store.paused(turn.id).unwrap_or(false) {
                    "paused"
                } else {
                    "failed"
                },
                body.0["error"].as_str(),
            ) {
                eprintln!("保存失败状态时出错: {error}");
            }
            self.failures.retain(|f| f.conversation_id != id);
            self.failures.push_front(FailedTurn {
                conversation_id: id,
                at: Instant::now(),
                detail: json!({ "id": turn.id, "agent_id": turn.work.agent_id, "message": turn.work.message, "workspace_id":turn.work.workspace_id,"workflow":turn.work.workflow.is_some(),"inference":turn.work.inference,"error": body.0["error"] }),
            });
            // 全局只保留最近 64 条，每个会话至多一条。多个页面都可以读取同一条失败记录。
            self.failures.truncate(64);
        }
        if let Some(sender) = turn.reply {
            let reply =
                saved.and_then(|info| history::snapshot(store, &info, self.progress(id), managed));
            let _ = sender.send(reply);
        }
    }
}

pub(super) fn cancelled() -> ApiError {
    api_error(StatusCode::CONFLICT, "回合已停止")
}
