//! 仅管理内存中的排队、抢占名额、取消信号与进度。不读取数据库，不等待模型。
use super::{Reply, RunError, RunResult, submit::Inference};
use crate::{cancellation::RunCancellation, tools::ApprovalGate};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(PartialEq)]
pub struct Revision {
    run: i64,
    count: usize,
    partial_bytes: usize,
    steering: (usize, usize, bool),
    approval: Option<(u64, bool)>,
}

pub(super) struct PendingTurn {
    queued_at: Instant,
    project: i64,
    active: bool,
    pub work: Arc<TurnWork>,
    pub reply: Option<Reply>,
}

/// 队首交给后台任务的用户输入和停止信号。
pub(super) struct TurnWork {
    pub(super) run_id: i64,
    pub(super) workspace_id: Option<i64>,
    pub(super) inference: Option<Inference>,
    pub(super) workflow: Option<crate::agent::Workflow>,
    /// 入队时选定执行助手，真正执行到队首时读取该助手的配置。
    pub(super) agent_id: i64,
    pub(super) message: String,
    pub(super) cancel: Arc<RunCancellation>,
    pub(super) partial: Arc<Mutex<String>>,
    pub(super) steering: crate::conversation::Steering,
    pub(super) approvals: Option<Arc<ApprovalGate>>,
}

/// 留给刷新页面读取的失败记录，包含所属会话、失败时间、用户原文及错误。
struct FailedTurn {
    conversation_id: i64,
    at: Instant,
    detail: Value,
}

/// 会话内串行，项目之间竞争全局名额。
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
    pub(super) fn revisions(&self) -> HashMap<i64, Revision> {
        self.active
            .iter()
            .map(|(&id, queue)| {
                let head = &queue[0].work;
                (
                    id,
                    Revision {
                        run: head.run_id,
                        count: queue.len(),
                        partial_bytes: head.partial.lock().unwrap().len(),
                        steering: head.steering.revision(),
                        approval: head.approvals.as_ref().and_then(|c| c.revision()),
                    },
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
    pub(super) fn claim(&mut self) -> Vec<(i64, Arc<TurnWork>)> {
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

    pub fn contains(&self, id: i64) -> bool {
        self.active.contains_key(&id)
    }

    pub fn full(&self) -> bool {
        self.active.values().map(VecDeque::len).sum::<usize>() >= self.limit
    }

    pub fn clear_failure(&mut self, id: i64) {
        self.failures.retain(|f| f.conversation_id != id);
    }

    pub fn push(&mut self, id: i64, project: i64, work: TurnWork, reply: Option<Reply>) {
        self.clear_failure(id);
        self.active.entry(id).or_default().push_back(PendingTurn {
            queued_at: Instant::now(),
            project,
            active: false,
            work: Arc::new(work),
            reply,
        });
    }

    /// 已运行的队首只由其工作任务移出。主动取消时保留位置，直到资源已回收。
    pub fn take_head(&mut self, id: i64) -> PendingTurn {
        let queue = self.active.get_mut(&id).expect("运行中的会话应有队列");
        let head = queue.pop_front().expect("运行中的回合应在队首");
        debug_assert!(head.active);
        if queue.is_empty() {
            self.active.remove(&id);
        }
        head
    }

    pub fn fail(&mut self, id: i64, work: &TurnWork, error: &str) {
        self.clear_failure(id);
        let mut detail = work.summary();
        detail["error"] = json!(error);
        self.failures.push_front(FailedTurn {
            conversation_id: id,
            at: Instant::now(),
            detail,
        });
        self.failures.truncate(64);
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
                let mut info = turn.work.summary();
                info["status"] = json!(if turn.work.cancel.is_cancelled() {
                    "stopping"
                } else if turn.active {
                    "running"
                } else {
                    "queued"
                });
                if info["status"] != "running" {
                    info["can_steer"] = json!(false);
                }
                if !turn.work.cancel.is_cancelled()
                    && let Some(command) = turn.work.approvals.as_ref().and_then(|c| c.progress())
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

    /// 引导不能跟着队首变化而改投下一回合。
    pub(super) fn running(&self, chat: i64, run: i64) -> Option<&TurnWork> {
        let head = self.active.get(&chat)?.front()?;
        (head.active && head.work.run_id == run && !head.work.cancel.is_cancelled())
            .then_some(&head.work)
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
            .filter(|head| head.work.run_id == turn && !head.work.cancel.is_cancelled())
            .and_then(|head| head.work.approvals.as_ref())
            .is_some_and(|gate| gate.decide(command, allow, scope))
    }

    pub(super) fn stop_all(&self) {
        for turn in self.active.values().flatten() {
            turn.work.cancel.cancel();
        }
    }

    /// 排队中的回合直接移除。正在运行的回合由原任务清理，再接着执行队列中的下一条。
    pub fn cancel(
        &mut self,
        id: i64,
        turn_id: i64,
        record: impl FnOnce(bool) -> RunResult<()>,
    ) -> RunResult<()> {
        let finished = || RunError::Missing("该回合已结束".into());
        let queue = self.active.get_mut(&id).ok_or_else(finished)?;
        let index = queue
            .iter()
            .position(|turn| turn.work.run_id == turn_id)
            .ok_or_else(finished)?;

        // 先持久化状态。数据库失败时，队列与取消信号都保持原样。
        record(queue[index].active)?;
        if queue[index].active {
            queue[0].work.cancel.cancel();
        } else if let Some(reply) = queue.remove(index).and_then(|turn| turn.reply) {
            let _ = reply.send(Err(RunError::cancelled()));
        }
        if queue.is_empty() {
            self.active.remove(&id);
        }
        Ok(())
    }
}
impl TurnWork {
    fn summary(&self) -> Value {
        let mut summary = json!({"id":self.run_id,"agent_id":self.agent_id,"message":self.message,"workspace_id":self.workspace_id,"workflow":self.workflow.is_some(),"inference":self.inference});
        let (messages, applied, closed) = self.steering.snapshot();
        summary["can_steer"] = json!(!closed);
        if !messages.is_empty() {
            summary["steering"] = Value::Array(
                messages
                    .into_iter()
                    .enumerate()
                    .map(|(i, message)| json!({"message":message,"pending":i >= applied}))
                    .collect(),
            );
        }
        summary
    }
}
