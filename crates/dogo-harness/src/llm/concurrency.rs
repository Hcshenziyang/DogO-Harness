//! 一次推理同时占用全局和模型来源的名额。两者都空闲才发放，避免某个
//! 来源的等待者占住全局名额，或让别的来源排在它后面空等。
use super::ModelClient;
use crate::config::{MAX_MODEL_CONCURRENCY, private_file};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
    time::Instant,
};
use tokio::sync::oneshot;

const FILE: &str = "concurrency.json";

/// 面板只提交改过的项。未设置的全局值跟随启动配置，新连接按来源类型取默认值。
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConcurrencySettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    global: Option<usize>,
    sources: BTreeMap<String, usize>,
}

impl ConcurrencySettings {
    fn validate(&self) -> Result<(), String> {
        if self
            .global
            .iter()
            .chain(self.sources.values())
            .any(|n| !(1..=MAX_MODEL_CONCURRENCY).contains(n))
        {
            return Err(format!("并发上限需要介于 1 和 {MAX_MODEL_CONCURRENCY}"));
        }
        Ok(())
    }

    fn source_limit(&self, id: &str) -> usize {
        self.sources
            .get(id)
            .copied()
            .unwrap_or(if id == "omlx" { 1 } else { 5 })
    }
}

struct Waiting {
    project: Option<i64>,
    interactive: bool,
    since: Instant,
    source: String,
    ready: oneshot::Sender<()>,
}

#[derive(Default)]
struct State {
    limits: ConcurrencySettings,
    priorities: BTreeMap<i64, u8>,
    next_id: u64,
    waiting: BTreeMap<u64, Waiting>,
    stopping: bool,
    active: usize,
    by_source: BTreeMap<String, usize>,
}

impl State {
    fn free(&self, source: &str) -> usize {
        self.limits
            .source_limit(source)
            .saturating_sub(self.by_source.get(source).copied().unwrap_or(0))
    }

    /// 每次有名额时按最新项目优先级重新选人。每等满 30 秒加一分，
    /// 同分时先响应用户的即时讨论，再按入队顺序。已经发出的请求不被打断。
    fn dispatch(&mut self, global: usize) {
        let now = Instant::now();
        while !self.stopping && self.active < global {
            let next = self
                .waiting
                .iter()
                .filter(|(_, w)| self.free(&w.source) > 0)
                .max_by_key(|(id, w)| {
                    let priority = w
                        .project
                        .and_then(|p| self.priorities.get(&p))
                        .copied()
                        .unwrap_or(2);
                    let score = u64::from(priority) + now.duration_since(w.since).as_secs() / 30;
                    (score, w.interactive, std::cmp::Reverse(**id))
                })
                .map(|(&id, _)| id);
            let Some(id) = next else { break };
            let w = self.waiting.remove(&id).unwrap();
            self.active += 1;
            *self.by_source.entry(w.source).or_default() += 1;
            // 即使等待者在收到唤醒前被取消，Permit 也会归还刚预留的两个名额。
            let _ = w.ready.send(());
        }
    }
}

pub(super) struct Scheduler {
    default_global: usize,
    state: Mutex<State>,
}

impl Scheduler {
    pub(super) fn load(directory: &Path, default_global: usize) -> Result<Self, String> {
        let limits: ConcurrencySettings = match std::fs::read(directory.join(FILE)) {
            Ok(data) => serde_json::from_slice(&data)
                .map_err(|_| "模型并发配置损坏，请检查 concurrency.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => return Err("模型并发配置不可读".into()),
        };
        limits.validate()?;
        Ok(Self {
            default_global,
            state: Mutex::new(State {
                limits,
                ..Default::default()
            }),
        })
    }

    fn global(&self, s: &State) -> usize {
        s.limits.global.unwrap_or(self.default_global)
    }

    pub(super) async fn acquire(
        &self,
        source: String,
        project: Option<i64>,
        interactive: bool,
    ) -> Permit<'_> {
        let (ready, receive) = oneshot::channel();
        let permit = {
            let mut s = self.state.lock().unwrap();
            let id = s.next_id;
            s.next_id += 1;
            s.waiting.insert(
                id,
                Waiting {
                    project,
                    interactive,
                    since: Instant::now(),
                    source: source.clone(),
                    ready,
                },
            );
            let global = self.global(&s);
            s.dispatch(global);
            Permit {
                scheduler: self,
                id,
                source,
            }
        };
        receive.await.expect("只有分配名额或撤销等待才会移除请求");
        permit
    }

    fn view(&self, ids: BTreeSet<String>) -> Value {
        let s = self.state.lock().unwrap();
        let sources: BTreeMap<_, _> = ids
            .into_iter()
            .map(|id| {
                let limit = s.limits.source_limit(&id);
                (id, limit)
            })
            .collect();
        json!({"global":self.global(&s), "sources":sources})
    }

    /// 保存与连接变更在运行服务内串行。写文件期间放开调度锁，失败时运行中的配置不变。
    fn update(
        &self,
        directory: &Path,
        ids: &BTreeSet<String>,
        patch: ConcurrencySettings,
    ) -> Result<(), String> {
        patch.validate()?;
        if patch.global.is_none() && patch.sources.is_empty() {
            return Err("请指定要修改的并发上限".into());
        }
        if patch.sources.keys().any(|id| !ids.contains(id)) {
            return Err("模型来源已变化，请刷新后再保存".into());
        }
        let mut limits = self.state.lock().unwrap().limits.clone();
        limits.global = patch.global.or(limits.global);
        limits.sources.extend(patch.sources);
        private_file(directory, FILE, &limits).map_err(|_| "无法保存模型并发设置")?;
        let mut state = self.state.lock().unwrap();
        state.limits = limits;
        let global = self.global(&state);
        state.dispatch(global);
        Ok(())
    }
}

/// 排队和执行共用一份凭证。取消、超时、改口、正常返回都会经过这里。
pub(super) struct Permit<'a> {
    scheduler: &'a Scheduler,
    id: u64,
    source: String,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut s = self.scheduler.state.lock().unwrap();
        if s.waiting.remove(&self.id).is_some() {
            return;
        }
        s.active -= 1;
        let used = s.by_source.get_mut(&self.source).unwrap();
        *used -= 1;
        if *used == 0 {
            s.by_source.remove(&self.source);
        }
        let global = self.scheduler.global(&s);
        s.dispatch(global);
    }
}

impl ModelClient {
    /// 管道关闭后由运行服务统一取消所有任务，期间归还的名额不能再唤醒新推理。
    pub(crate) fn stop_dispatch(&self) {
        self.scheduler.state.lock().unwrap().stopping = true;
    }

    pub(crate) fn set_project_priorities(&self, priorities: BTreeMap<i64, u8>) {
        self.scheduler.state.lock().unwrap().priorities = priorities;
    }

    pub(crate) fn set_project_priority(&self, project: i64, priority: u8) {
        self.scheduler
            .state
            .lock()
            .unwrap()
            .priorities
            .insert(project, priority);
    }

    pub(crate) fn available_slots(&self, model: &str) -> usize {
        let s = self.scheduler.state.lock().unwrap();
        self.scheduler
            .global(&s)
            .saturating_sub(s.active)
            .min(s.free(&crate::model::ModelRef::parse(model).source_id()))
    }

    fn source_ids(&self) -> BTreeSet<String> {
        self.sources()
            .0
            .into_iter()
            .map(|source| source.id)
            .collect()
    }

    pub fn concurrency(&self) -> Value {
        self.scheduler.view(self.source_ids())
    }

    pub(crate) fn update_concurrency(&self, patch: ConcurrencySettings) -> Result<Value, String> {
        let ids = self.source_ids();
        let directory = self.catalog.read().unwrap().directory.clone();
        self.scheduler.update(&directory, &ids, patch)?;
        Ok(self.scheduler.view(ids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::poll;
    use std::time::Duration;

    fn scheduler(global: usize) -> Scheduler {
        Scheduler {
            default_global: global,
            state: Mutex::default(),
        }
    }

    #[tokio::test]
    async fn cancel_while_queued_or_just_granted_never_leaks_capacity() {
        let queue = scheduler(1);
        let first = queue.acquire("gateway".into(), None, false).await;
        let mut cancelled = Box::pin(queue.acquire("gateway".into(), None, false));
        let mut granted = Box::pin(queue.acquire("omlx".into(), None, false));
        let mut next = Box::pin(queue.acquire("gateway".into(), None, false));
        assert!(poll!(&mut cancelled).is_pending());
        assert!(poll!(&mut granted).is_pending());
        assert!(poll!(&mut next).is_pending());
        drop(cancelled);
        drop(first);
        assert!(poll!(&mut next).is_pending());
        // 已经为 oMLX 留好名额，但它在下一次 poll 前被撤销。
        drop(granted);
        assert!(poll!(&mut next).is_ready());
        let state = queue.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert!(state.waiting.is_empty() && state.by_source.is_empty());
    }

    #[tokio::test]
    async fn aging_then_interactive_then_fifo_break_ties() {
        let queue = scheduler(1);
        let first = queue.acquire("omlx".into(), None, false).await;
        let mut old = Box::pin(queue.acquire("gateway".into(), Some(42), false));
        let mut a = Box::pin(queue.acquire("gateway".into(), None, false));
        let mut b = Box::pin(queue.acquire("gateway".into(), None, false));
        let mut discussion = Box::pin(queue.acquire("omlx".into(), None, true));
        assert!(poll!(&mut old).is_pending());
        assert!(poll!(&mut a).is_pending());
        assert!(poll!(&mut b).is_pending());
        assert!(poll!(&mut discussion).is_pending());
        {
            let mut s = queue.state.lock().unwrap();
            s.priorities.insert(42, 0);
            s.waiting.first_entry().unwrap().get_mut().since -= Duration::from_secs(91);
        }
        drop(first);
        assert!(poll!(&mut old).is_ready());
        assert!(poll!(&mut discussion).is_ready());
        assert!(poll!(&mut a).is_ready());
        assert!(poll!(&mut b).is_ready());
    }

    #[tokio::test]
    async fn full_source_does_not_reserve_global_capacity() {
        let queue = scheduler(2);
        let local = queue.acquire("omlx".into(), None, false).await;
        let mut waiting = Box::pin(queue.acquire("omlx".into(), None, true));
        assert!(poll!(&mut waiting).is_pending());
        let mut remote = Box::pin(queue.acquire("gateway".into(), None, false));
        assert!(poll!(&mut remote).is_ready());
        assert!(poll!(&mut waiting).is_pending());
        drop(local);
        assert!(poll!(&mut waiting).is_ready());
    }
}
