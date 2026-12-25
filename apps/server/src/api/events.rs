//! 通知只带标识符，工具参数通过本地管道复核并领取。
use super::*;
use std::{collections::BTreeSet, time::Duration};

/// 事件驱动地合并同一会话的连续变化，避免正文增量逐条唤醒桌面客户端。
pub(super) async fn notify(state: Arc<AppState>) {
    let mut events = state.runs.subscribe();
    let mut previous = state.runs.revisions();
    loop {
        let first = tokio::select! {
            _=state.shutdown.cancelled()=>break,
            event=events.next()=>event,
        };
        let Some(first) = first else {
            break;
        };
        let mut dirty = BTreeSet::new();
        if let Ok(event) = first {
            dirty.insert(event.conversation_id);
        }
        tokio::select! {
            _=state.shutdown.cancelled()=>break,
            _=tokio::time::sleep(Duration::from_millis(20))=>{}
        }
        while let Some(event) = events.try_next() {
            if let Ok(event) = event {
                dirty.insert(event.conversation_id);
            }
        }
        // 事件丢失或状态变化没有对应事件时，用当前修订号做一次事件后对账，不做定时轮询。
        let now = state.runs.revisions();
        for (id, value) in &now {
            if previous.get(id) != Some(value) {
                dirty.insert(*id);
            }
        }
        for id in previous.keys() {
            if !now.contains_key(id) {
                dirty.insert(*id);
            }
        }
        for (chat, revision) in &now {
            if let Some(step) = revision.computer
                && previous.get(chat).and_then(|v| v.computer) != Some(step)
            {
                eprintln!("DOGO_COMPUTER {chat} {} {step}", revision.run);
            }
        }
        for (chat, old) in &previous {
            if now.get(chat).map(|v| v.run) != Some(old.run) {
                eprintln!("DOGO_COMPUTER_END {}", old.run);
            }
        }
        previous = now;
        for id in dirty {
            finished(id);
        }
    }
}

fn finished(id: i64) {
    eprintln!("DOGO_EVENT {id}");
}
