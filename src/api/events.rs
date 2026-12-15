//! Coalesce streaming deltas. Only chat ids cross the private wake-up pipe.
use super::*;
use axum::response::{
    IntoResponse,
    sse::{Event, KeepAlive, Sse},
};
use futures_util::stream;
use std::{convert::Infallible, time::Duration};

pub(super) async fn stream_chat(
    State(state): State<Arc<AppState>>,
    Path(chat): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    state.store.info(chat).map_err(database_error)?;
    let updates = stream::unfold(
        (state, String::new()),
        move |(state, mut last)| async move {
            loop {
                let now = state.with_queues(|q| {
                    let progress = state
                        .store
                        .add_progress(chat, q.progress(chat), state.desktop)
                        .ok()?;
                    let version = state.store.timeline_version(chat).ok()?;
                    Some(json!({"progress":progress,"version":version}).to_string())
                })?;
                if now != last {
                    last = now;
                    let event = Event::default().data(last.as_str());
                    return Some((Ok::<_, Infallible>(event), (state, last)));
                }
                tokio::select! {
                    _=state.shutdown.cancelled()=>return None,
                    _=tokio::time::sleep(Duration::from_millis(125))=>{}
                }
            }
        },
    );
    Ok(Sse::new(updates).keep_alive(KeepAlive::default()))
}

pub(super) async fn notify(state: Arc<AppState>) {
    let mut previous = std::collections::HashMap::new();
    loop {
        tokio::select! {
            _=state.shutdown.cancelled()=>break,
            _=tokio::time::sleep(Duration::from_millis(100))=>{}
        }
        let now = state.with_queues(|q| q.revisions());
        for (id, value) in &now {
            if previous.get(id) != Some(value) {
                eprintln!("DOGO_EVENT {id}")
            }
        }
        for id in previous.keys() {
            if !now.contains_key(id) {
                eprintln!("DOGO_EVENT {id}")
            }
        }
        previous = now;
    }
}
