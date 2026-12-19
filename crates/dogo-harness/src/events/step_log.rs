//! 将一次并行执行的事件关联到同一次尝试。作用域跟随执行 future，不能用助手 ID 推断。
use dogo_storage::{SqliteStore, StepKind, StepStart};
use rusqlite::Result;

tokio::task_local! {
    pub(crate) static WORKER_STEP: i64;
}

pub(crate) fn current_worker() -> Option<i64> {
    WORKER_STEP.try_with(|id| *id).ok()
}

pub(crate) trait StepLog {
    fn begin_step(
        &self,
        run: i64,
        agent: i64,
        kind: StepKind,
        name: &str,
        call_id: Option<&str>,
        detail: Option<&str>,
    ) -> Result<i64>;
}

impl StepLog for SqliteStore {
    fn begin_step(
        &self,
        run: i64,
        agent: i64,
        kind: StepKind,
        name: &str,
        call_id: Option<&str>,
        detail: Option<&str>,
    ) -> Result<i64> {
        self.record_step(StepStart {
            run,
            agent,
            kind,
            name,
            call_id,
            detail,
            worker: current_worker(),
            argument_digest: None,
        })
    }
}
