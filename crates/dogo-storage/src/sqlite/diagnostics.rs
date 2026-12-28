//! 诊断默认关闭。只记录调用位置、耗时和语句数量，不记录 SQL、参数或会话正文。
use super::SqliteStore;
use rusqlite::{
    Connection, Result,
    trace::{TraceEvent, TraceEventCodes},
};
use std::{
    ops::{Deref, DerefMut},
    panic::Location,
    sync::{
        Arc, MutexGuard,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Profile {
    count: AtomicU64,
    total: AtomicU64,
    longest: AtomicU64,
}

impl Profile {
    pub(super) fn install(db: &mut Connection) -> Result<Option<Arc<Self>>> {
        if std::env::var("DOGO_DIAGNOSTICS").as_deref() != Ok("1") {
            return Ok(None);
        }
        let profile = Arc::new(Self::default());
        let capture = profile.clone();
        db.trace_v2(
            TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Profile(_, duration) = event {
                    let us = duration.as_micros() as u64;
                    capture.count.fetch_add(1, Relaxed);
                    capture.total.fetch_add(us, Relaxed);
                    capture.longest.fetch_max(us, Relaxed);
                }
            }),
        )?;
        Ok(Some(profile))
    }
}

struct Timing<'a> {
    profile: &'a Profile,
    acquired: Instant,
    waited: Duration,
    source: &'static Location<'static>,
}

pub(super) struct Guard<'a> {
    connection: Option<MutexGuard<'a, Connection>>,
    timing: Option<Timing<'a>>,
}

impl Deref for Guard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.connection.as_deref().unwrap()
    }
}
impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_deref_mut().unwrap()
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if let Some(t) = &self.timing {
            // 只在连接独占期间读取统计，写诊断管道前先归还连接。
            let count = t.profile.count.swap(0, Relaxed);
            let sql = t.profile.total.swap(0, Relaxed);
            let longest = t.profile.longest.swap(0, Relaxed);
            let held = t.acquired.elapsed();
            drop(self.connection.take());
            let file = t.source.file().rsplit('/').next().unwrap_or("sqlite");
            eprintln!(
                "DOGO_DB source={file}:{} wait_us={} hold_us={} statements={count} sql_us={sql} max_sql_us={longest}",
                t.source.line(),
                t.waited.as_micros(),
                held.as_micros()
            );
        }
    }
}

impl SqliteStore {
    #[track_caller]
    pub(super) fn db(&self) -> Guard<'_> {
        let start = self.profile.as_ref().map(|p| (p, Instant::now()));
        let connection = self
            .connection
            .lock()
            .expect("SQLite connection mutex poisoned");
        let source = Location::caller();
        let timing = start.map(|(profile, start)| {
            let acquired = Instant::now();
            Timing {
                profile,
                acquired,
                waited: acquired - start,
                source,
            }
        });
        Guard {
            connection: Some(connection),
            timing,
        }
    }
}
