//! 运行事件负责唤醒传输层。Web 仍发送既有时间线 JSON，桌面管道仍只传会话 ID。
use super::*;
use axum::response::{
    IntoResponse,
    sse::{Event, KeepAlive, Sse},
};
use futures_util::stream;
use std::{collections::BTreeSet, convert::Infallible, time::Duration};

pub(super) async fn stream_chat(
    State(state): State<Arc<AppState>>,
    Path(chat): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    state.store.info(chat).map_err(database_error)?;
    let events = state.runs.subscribe();
    let updates = stream::unfold(
        (state, events, String::new(), true),
        move |(state, mut events, mut last, mut dirty)| async move {
            loop {
                if dirty {
                    dirty = false;
                    let now = state.runs.timeline(chat).ok()?.to_string();
                    if now != last {
                        last = now;
                        let event = Event::default().data(last.as_str());
                        return Some((Ok::<_, Infallible>(event), (state, events, last, false)));
                    }
                }
                tokio::select! {
                    _=state.shutdown.cancelled()=>return None,
                    event=events.next()=>match event {
                        Some(Ok(event)) if event.conversation_id == chat => dirty = true,
                        Some(Ok(_)) => {}
                        Some(Err(_)) => dirty = true,
                        None => return None,
                    },
                }
            }
        },
    );
    Ok(Sse::new(updates).keep_alive(KeepAlive::default()))
}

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
        previous = now;
        for id in dirty {
            finished(id);
        }
    }
}

fn finished(id: i64) {
    eprintln!("DOGO_EVENT {id}");
}
