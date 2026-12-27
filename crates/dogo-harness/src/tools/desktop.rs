//! 一份桌面只有一个执行者。进程内用排队锁，另用同一登录用户的文件锁覆盖不同的管道、数据目录和应用实例。
//! 领取前等待，不占驱动执行超时。保留短暂操作权，允许一次观察、操作、读回连续完成。
use super::router::Call;
use dogo_agent::{Event, ToolError};
use std::{
    fs::File,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex as Queue, MutexGuard};
use tokio_util::sync::CancellationToken;

static DESKTOP: Queue<()> = Queue::const_new(());
const IDLE: Duration = Duration::from_secs(15);
const GROUP: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Access {
    idle: Arc<Mutex<Option<Lease>>>,
    waiting: AtomicBool,
    pub stopped: CancellationToken,
}

pub(super) struct Lease {
    _turn: MutexGuard<'static, ()>,
    _file: File,
    agent: i64,
    started: Instant,
    returned: Instant,
}

#[cfg(unix)]
fn try_lock(kind: &str) -> std::io::Result<Option<File>> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let uid = unsafe { libc::geteuid() };
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(format!("/tmp/dev.dogoharness.{uid}.{kind}.lock"))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 {
        return Err(std::io::Error::other("桌面锁文件无效"));
    }
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(unix))]
fn try_lock(_: &str) -> std::io::Result<Option<File>> {
    Err(std::io::Error::other("当前平台不支持本机桌面锁"))
}

impl Access {
    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    pub fn release(&self) {
        self.idle.lock().unwrap().take();
    }

    pub fn close(&self) {
        self.stopped.cancel();
        self.release();
    }

    async fn acquire(&self, agent: i64) -> std::io::Result<(Lease, bool)> {
        let prior = self.idle.lock().unwrap().take();
        if let Some(lease) = prior
            && lease.agent == agent
            && lease.started.elapsed() < GROUP
            && lease.returned.elapsed() < IDLE
            && try_lock("human")?.is_some()
        {
            return Ok((lease, true));
        }
        let turn = DESKTOP.lock().await;
        loop {
            if let Some(file) = try_lock("desktop")?
                && try_lock("human")?.is_some()
            {
                let now = Instant::now();
                return Ok((
                    Lease {
                        _turn: turn,
                        _file: file,
                        agent,
                        started: now,
                        returned: now,
                    },
                    false,
                ));
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }

    pub(super) async fn enter(&self, call: &Call<'_>) -> Result<(Lease, bool), ToolError> {
        struct Waiting<'a>(&'a AtomicBool);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        self.waiting.store(true, Ordering::Release);
        let _reset = Waiting(&self.waiting);
        let acquire = self.acquire(call.tools.agent_id);
        tokio::pin!(acquire);
        let mut notified = false;
        loop {
            tokio::select! {
                biased;
                _ = self.stopped.cancelled() => return Err(ToolError::not_executed("窗口操作已暂停")),
                _ = call.tools.cancel.cancelled() => return Err(ToolError::not_executed("回合已取消")),
                _ = call.tools.superseded.cancelled() => return Err(ToolError::not_executed(super::SUPERSEDED)),
                result = &mut acquire => return result.map_err(|e| ToolError::not_executed(format!("无法锁定桌面：{e}"))),
                _ = tokio::time::sleep(Duration::from_millis(150)), if !notified => {
                    notified = true;
                    call.events.emit(Event::ToolProgress {
                        call_id: &call.request.call_id, message: "等待其他任务或用户交还桌面",
                    });
                }
            }
        }
    }

    pub(super) fn keep(&self, mut lease: Lease) {
        let mut idle = self.idle.lock().unwrap();
        if self.stopped.is_cancelled() || lease.started.elapsed() >= GROUP {
            return;
        }
        lease.returned = Instant::now();
        let stamp = lease.returned;
        let delay = IDLE.min(GROUP.saturating_sub(lease.started.elapsed()));
        *idle = Some(lease);
        let slot = Arc::downgrade(&self.idle);
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if let Some(slot) = slot.upgrade() {
                let mut current = slot.lock().unwrap();
                if current.as_ref().is_some_and(|l| l.returned == stamp) {
                    current.take();
                }
            }
        });
    }
}
