//! 不启动 HTTP 或模型即可验证队列仲裁、取消边界和恢复时的副作用分类。
use super::{
    RunError, interruption_policy,
    queue::{TurnQueues, TurnWork},
};
use crate::steps::StepLog;
use crate::{
    agent::DEFAULT_AGENT_ID,
    store::{SqliteStore, StepKind},
};
use serde_json::json;
use std::path::Path;

fn work(run_id: i64) -> TurnWork {
    TurnWork {
        run_id,
        agent_id: DEFAULT_AGENT_ID,
        message: format!("turn-{run_id}"),
        workspace_id: None,
        inference: None,
        workflow: None,
        approvals: None,
        partial: Default::default(),
        commentary: Default::default(),
        steering: Default::default(),
        cancel: Default::default(),
    }
}

fn claim(queue: &mut TurnQueues) -> Vec<i64> {
    queue.claim().iter().map(|(_, work)| work.run_id).collect()
}

#[test]
fn independent_chats_share_all_slots_in_priority_order() {
    // 低优先级任务先入队，仍让同项目下两个高优先级会话先并行执行。
    let mut q = TurnQueues::new(4, 2, [(7, 5), (8, 1)].into());
    q.push(12, 8, work(4), None);
    q.push(10, 7, work(1), None);
    q.push(10, 7, work(2), None);
    q.push(11, 7, work(3), None);
    assert!(q.full());
    assert_eq!(claim(&mut q), [1, 3]);
    assert!(claim(&mut q).is_empty());
    q.take_head(10);
    assert_eq!(claim(&mut q), [2]);
    q.take_head(10);
    assert_eq!(claim(&mut q), [4]);
}

#[test]
fn failed_cancellation_keeps_queue_and_running_turn_intact() {
    let mut q = TurnQueues::new(2, 1, Default::default());
    q.push(10, 7, work(1), None);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    q.push(10, 7, work(2), Some(tx));
    let turn = q.claim().pop().unwrap().1;
    assert!(
        q.cancel(10, 1, |_| Err(RunError::Internal("写入中断".into())))
            .is_err()
    );
    assert!(!turn.cancel.is_cancelled());
    q.cancel(10, 2, |active| {
        assert!(!active);
        Ok(())
    })
    .unwrap();
    assert!(matches!(rx.try_recv(), Ok(Err(RunError::Conflict(_)))));
    q.cancel(10, 1, |active| {
        assert!(active);
        Ok(())
    })
    .unwrap();
    assert!(turn.cancel.is_cancelled());
    assert!(!q.idle());
    assert!(q.claim().is_empty());
    q.take_head(10);
    assert!(q.idle());
}

#[test]
fn crash_and_pause_share_the_same_interruption_rules() {
    let s = SqliteStore::open(Path::new(":memory:"), "test").unwrap();
    let read_only = interruption_policy();
    for crash in [false, true] {
        let chat = s.create(DEFAULT_AGENT_ID, None).unwrap().id;
        let run = s
            .create_run(chat, DEFAULT_AGENT_ID, None, "test", &json!({}))
            .unwrap();
        for (kind, name) in [
            (StepKind::Approval, "test_wait"),
            (StepKind::Tool, "read_file"),
            (StepKind::Tool, "load_skill"),
            (StepKind::Tool, "edit_file"),
            (StepKind::Tool, "external"),
        ] {
            s.begin_step(run, DEFAULT_AGENT_ID, kind, name, None, None)
                .unwrap();
        }
        if crash {
            s.interrupt_abandoned_runs(&read_only).unwrap();
        } else {
            s.set_run_status(run, "paused", None, &read_only).unwrap();
        }
        let rows = s.runs(chat, true).unwrap();
        let statuses: Vec<_> = rows[0]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            [
                "not_executed",
                "interrupted",
                "interrupted",
                "unknown",
                "unknown"
            ]
        );
    }
}
