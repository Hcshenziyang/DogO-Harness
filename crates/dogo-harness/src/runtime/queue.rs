//! 第 2 站：在内存里排队。先看 push 如何入队，再看 claim 如何选出可以启动的任务。
//! 例如同一会话连续发了 A、B 两条消息，A 完成前 B 必须等待。其他会话有名额就能同时跑。
use super::{Reply, RunError, RunResult, RunService, handle::RunInference};
use crate::{
    cancellation::RunCancellation,
    events::{RunActor, RunEventKind, RunFailure, RunObservation, RunStatus},
    tools::ApprovalGate,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

// ************************************************************************
// 一、队列里存了什么？
// ************************************************************************
/// 页面可以比较前后两次的值，判断队首、排队数量、已生成文字长度或审批状态有没有变化。
#[derive(PartialEq)]
pub struct Revision {
    pub run: i64,
    pub computer: Option<i64>,
    count: usize,
    partial_bytes: usize,
    steering: (usize, usize, bool),
    discussion: u64,
    approval: Option<(u64, bool)>,
    permissions: Vec<Option<crate::tools::PermissionMode>>,
}

/// 队列中的一项。拿到执行名额后只把 active 改为 true，任务结束时才移除。
pub(super) struct PendingTurn {
    queued_at: Instant,
    project: i64,
    active: bool,
    pub work: Arc<TurnWork>,
    /// 如果调用方正在 chat 里等结果，这里就保存发回结果的那一端。
    pub reply: Option<Reply>,
}

/// 后台任务和队列共享这份数据。页面能看到已生成的文字，也能发出取消信号。
pub(super) struct TurnWork {
    pub(crate) permission_mode: crate::tools::LivePermissionMode,
    pub(super) run_id: i64,
    pub(super) workspace_id: Option<i64>,
    pub(super) inference: Option<RunInference>,
    /// 入队时选定执行助手，真正执行到队首时读取该助手的配置。
    pub(super) agent_id: i64,
    pub(super) share_images_with: Option<String>,
    pub(super) images: Vec<String>,
    pub(super) running_model: std::sync::OnceLock<String>,
    pub(super) message: String,
    pub(super) cancel: Arc<RunCancellation>,
    pub(super) partial: Arc<Mutex<String>>,
    /// 最近一次随工具调用返回的主助手公开说明，仅供本轮进度展示。
    pub(super) commentary: Mutex<String>,
    pub(super) steering: crate::session::Steering,
    pub(super) approvals: Option<Arc<ApprovalGate>>,
    pub(super) observation: Arc<RunObservation>,
}

/// 留给刷新页面读取的失败记录，包含所属会话、失败时间、用户原文及错误。
struct FailedTurn {
    conversation_id: i64,
    at: Instant,
    detail: Value,
}

/// 各会话串行执行，跨会话按优先级和等待时长共享执行槽位。
pub(crate) struct TurnQueues {
    pub(super) restoring: bool,
    pub(super) idle_reviews: super::turn::supervisor::IdleReviews,
    /// 会话 ID → 按提交顺序排列的任务。每个会话只有第一条可以参与调度。
    active: HashMap<i64, VecDeque<PendingTurn>>,
    failures: VecDeque<FailedTurn>,
    /// 最多允许多少条任务尚未完成，排队中和执行中的都算。
    limit: usize,
    /// 所有会话加在一起，最多有多少条任务同时执行。
    pub(super) slots: usize,
    /// 项目 ID → 排队时的基础优先级。
    pub(super) priorities: BTreeMap<i64, u8>,
}

// ************************************************************************
// 二、查看队列和初始化限制
// ************************************************************************

impl TurnQueues {
    /// 每个有任务的会话只生成一份进度摘要，不复制整段回答。
    pub(crate) fn revisions(&self) -> HashMap<i64, Revision> {
        self.active
            .iter()
            .map(|(&id, queue)| {
                let head = &queue[0].work;
                (
                    id,
                    Revision {
                        run: head.run_id,
                        computer: head.approvals.as_ref().and_then(|a| a.window.waiting()),
                        count: queue.len(),
                        partial_bytes: head.partial.lock().unwrap().len(),
                        steering: head.steering.revision(),
                        discussion: head.steering.discussion_state().1,
                        approval: head.approvals.as_ref().and_then(|c| c.revision()),
                        permissions: queue
                            .iter()
                            .map(|t| t.work.permission_mode.current())
                            .collect(),
                    },
                )
            })
            .collect()
    }
    /// 队列里连正在执行的任务都没有时，才算空闲。
    pub(super) fn idle(&self) -> bool {
        self.active.is_empty()
    }
    /// 初始化所有会话共享的队列，并设置可同时受理的未完成回合总数。
    pub(super) fn new(limit: usize, slots: usize, priorities: BTreeMap<i64, u8>) -> Self {
        Self {
            active: HashMap::new(),
            restoring: false,
            idle_reviews: Default::default(),
            failures: VecDeque::new(),
            limit,
            slots,
            priorities,
        }
    }

    // ************************************************************************
    // 三、claim 决定这次轮到谁。由 mod.rs 的 dispatch 调用
    // ************************************************************************
    /// 返回能立即启动的会话 ID 和任务。选中后先占好名额，下一次调度就不会重复启动。
    pub(super) fn claim(&mut self) -> Vec<(i64, Arc<TurnWork>)> {
        let mut free = self.slots;
        let mut candidates = vec![];
        // 第 1 步：只看每个会话的第一条。已经运行的扣掉名额，其他的加入候选列表。
        for (&chat, q) in &self.active {
            let head = &q[0];
            if head.active {
                free = free.saturating_sub(1);
            } else {
                let priority = self.priorities.get(&head.project).copied().unwrap_or(2);
                // 每等满 30 秒加 1 分。Reverse 让高分排在前面，同分时先排队的优先。
                let score = priority as u64 + head.queued_at.elapsed().as_secs() / 30;
                candidates.push((std::cmp::Reverse(score), head.queued_at, chat));
            }
        }
        candidates.sort();
        let mut ready = vec![];
        // 第 2 步：从队首选中本次可以启动的会话，并在释放队列锁之前标记为运行中。
        for (_, _, chat) in candidates.into_iter().take(free) {
            let head = self.active.get_mut(&chat).unwrap().front_mut().unwrap();
            head.active = true;
            ready.push((chat, head.work.clone()));
        }
        ready
    }

    // ************************************************************************
    // 四、入队和移出队首
    // ************************************************************************
    /// 这个会话还有任务吗？正在执行的也算。
    pub fn contains(&self, id: i64) -> bool {
        self.active.contains_key(&id)
    }

    /// 重复提交需要接回仍在队列中的原运行观察状态。
    pub(super) fn observation(&self, id: i64, run: i64) -> Option<Arc<RunObservation>> {
        self.active
            .get(&id)?
            .iter()
            .find(|turn| turn.work.run_id == run)
            .map(|turn| Arc::clone(&turn.work.observation))
    }

    /// 提交新消息前，检查所有会话尚未完成的任务总数。
    pub fn full(&self) -> bool {
        self.active.values().map(VecDeque::len).sum::<usize>() >= self.limit
    }

    /// 清掉这个会话在内存里保留的旧错误，避免下一轮仍显示上次的失败。
    pub fn clear_failure(&mut self, id: i64) {
        self.failures.retain(|f| f.conversation_id != id);
    }

    /// submit.rs 从这里把消息放到对应会话的队尾。新会话先创建一个空队列。
    pub(super) fn push(&mut self, id: i64, project: i64, work: TurnWork, reply: Option<Reply>) {
        self.clear_failure(id);
        self.active.entry(id).or_default().push_back(PendingTurn {
            queued_at: Instant::now(),
            project,
            active: false,
            work: Arc::new(work),
            reply,
        });
    }

    /// worker.rs 收尾时移除队首。即使用户点了取消，也要等正在执行的任务停下来。
    pub(super) fn take_head(&mut self, id: i64) -> PendingTurn {
        let queue = self.active.get_mut(&id).expect("运行中的会话应有队列");
        let head = queue.pop_front().expect("运行中的回合应在队首");
        debug_assert!(head.active);
        if queue.is_empty() {
            self.active.remove(&id);
        }
        head
    }

    // ************************************************************************
    // 五、页面怎样看到任务进度和失败原因？
    // ************************************************************************
    /// 每个会话只留最近一次失败，所有会话合计最多保留 64 条。
    pub(super) fn fail(&mut self, id: i64, work: &TurnWork, error: &str) {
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
    /// 返回运行中和排队中的消息，以及最近五分钟内仍保留的失败记录。
    pub(crate) fn progress(&mut self, id: i64) -> Value {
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
                if !turn.work.cancel.is_cancelled()
                    && let Some(step) = turn
                        .work
                        .approvals
                        .as_ref()
                        .and_then(|a| a.window.waiting())
                {
                    info["computer_step"] = json!(step);
                }
                if turn
                    .work
                    .approvals
                    .as_ref()
                    .is_some_and(|a| a.window.access.waiting())
                {
                    info["computer_waiting"] = json!(true);
                    info["commentary"] = json!("等待其他任务或用户交还桌面");
                }
                let partial = turn.work.partial.lock().unwrap();
                if !partial.is_empty() {
                    info["partial"] = json!(&*partial);
                }
                let note = turn.work.commentary.lock().unwrap();
                if info["computer_waiting"] != true
                    && !note.is_empty()
                    && note.as_str() != partial.trim()
                    && info["status"] == "running"
                    && !info["steering"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|item| item["pending"] == true))
                {
                    info["commentary"] = json!(&*note);
                }
                info
            })
            .collect();
        let failure = self.failures.iter().find(|f| f.conversation_id == id);
        json!({ "turns": turns, "last_failure": failure.map(|f| &f.detail) })
    }

    // ************************************************************************
    // 六、处理审批和取消
    // ************************************************************************
    /// 引导不能跟着队首变化而改投下一回合。
    pub(super) fn running(&self, chat: i64, run: i64) -> Option<&TurnWork> {
        let head = self.active.get(&chat)?.front()?;
        (head.active && head.work.run_id == run && !head.work.cancel.is_cancelled())
            .then_some(&head.work)
    }

    pub(super) fn permission_targets(&self) -> impl Iterator<Item = (i64, &TurnWork)> {
        self.active.iter().flat_map(|(&chat, queue)| {
            queue.iter().filter_map(move |turn| {
                let work = turn.work.as_ref();
                if work.cancel.is_cancelled() {
                    return None;
                }
                Some((chat, work))
            })
        })
    }

    /// 只把审批决定交给编号匹配且未取消的队首，避免旧页面误批下一轮的操作。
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

    /// 只保留运行中的队首，由其 worker 保存停止快照。排队项从未执行，单独记为中断。
    pub(super) fn stop_all(&mut self, service: &RunService) {
        let mut waiting = Vec::new();
        self.active.retain(|_, queue| {
            let active = queue.front().filter(|turn| turn.active);
            if let Some(turn) = active {
                let work = &turn.work;
                if work.observation.status() != RunStatus::Stopping {
                    work.observation.transition(
                        RunStatus::Stopping,
                        RunEventKind::Stopping,
                        Some(RunActor::new(work.agent_id)),
                    );
                }
                work.cancel.cancel();
            }
            let keep = active.is_some();
            waiting.extend(queue.drain(usize::from(keep)..));
            keep
        });
        for turn in waiting {
            let reason = "服务已关闭，排队任务未执行";
            if let Err(error) =
                service.set_run_status(turn.work.run_id, "interrupted", Some(reason))
            {
                // 不重新入队。下次启动时 interrupt_abandoned_runs 会收尾未落库的状态。
                eprintln!("保存排队任务中断状态失败：{error}");
            }
            if let Some(reply) = turn.reply {
                let _ = reply.send(Err(RunError::Internal(reason.into())));
            }
            turn.work.observation.finish(
                RunStatus::Interrupted,
                Err(RunFailure::Internal(reason.into())),
            );
        }
    }

    /// 还在排队就直接移除。已经开始执行就发出取消信号，让 worker.rs 负责收尾。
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
            let work = &queue[0].work;
            if work.observation.status() != RunStatus::Stopping {
                work.observation.transition(
                    RunStatus::Stopping,
                    RunEventKind::Stopping,
                    Some(RunActor::new(work.agent_id)),
                );
            }
            work.cancel.cancel();
        } else {
            let turn = queue.remove(index).unwrap();
            if let Some(reply) = turn.reply {
                let _ = reply.send(Err(RunError::cancelled()));
            }
            turn.work.observation.finish(
                RunStatus::Cancelled,
                Err(RunFailure::Conflict("回合已停止".into())),
            );
        }
        if queue.is_empty() {
            self.active.remove(&id);
        }
        Ok(())
    }
}
impl TurnWork {
    /// 抽取页面显示任务时需要的基本信息，进度和失败记录共用。
    fn summary(&self) -> Value {
        let mut summary = json!({"id":self.run_id,"agent_id":self.agent_id,"message":self.message,"workspace_id":self.workspace_id,"inference":self.inference});
        if !self.images.is_empty() {
            summary["images"] = json!(self.images);
        }
        if let Some(mode) = self.permission_mode.current() {
            summary["permission_mode"] = json!(mode);
        }
        if let Some(model) = self
            .steering
            .model()
            .or_else(|| self.running_model.get().cloned())
        {
            summary["running_model"] = json!(model);
        }
        let (messages, applied, closed) = self.steering.snapshot();
        summary["can_steer"] = json!(!closed);
        if let Some(ready) = self.steering.discussion_state().0 {
            summary["can_discuss"] = json!(ready && !self.cancel.is_cancelled());
        }
        if !messages.is_empty() {
            summary["steering"] = Value::Array(
                messages
                    .into_iter()
                    .enumerate()
                    .map(|(i, (message, images))| {
                        let mut entry = json!({"message":message,"pending":i >= applied});
                        if !images.is_empty() {
                            entry["images"] = json!(images);
                        }
                        entry
                    })
                    .collect(),
            );
        }
        summary
    }
}

/// 项目排队优先级属于核心调度，与何时触发任务的计划规则分开。
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPriority {
    project: i64,
    priority: u8,
}

impl RunService {
    pub fn slots(&self) -> usize {
        self.with_queues(|q| q.slots)
    }

    pub fn set_project_priority(&self, input: ProjectPriority) -> RunResult<()> {
        if input.priority > 5 {
            return Err(RunError::invalid("项目排队优先级应为 0–5"));
        }
        self.store.project(input.project)?;
        self.with_queues(|q| {
            self.store
                .set_project_priority(input.project, input.priority)?;
            q.priorities.insert(input.project, input.priority);
            Ok(())
        })
    }
}
