//! 取消信号与文件最终替换共享锁，临时文件的准备工作无需阻塞取消。
use std::io::{self, ErrorKind};

/// Serialize the final rename with cancellation. Preparing a temporary file does
/// not hold this lock and a cancelled write discards that file on drop.
#[derive(Default)]
pub struct RunCancellation {
    token: tokio_util::sync::CancellationToken,
    commit: std::sync::Mutex<()>,
}

impl RunCancellation {
    pub fn cancel(&self) {
        let _guard = self.commit.lock().unwrap();
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub async fn cancelled(&self) {
        self.token.cancelled().await
    }

    pub fn commit_write(&self, replace: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        let _guard = self.commit.lock().unwrap();
        if self.token.is_cancelled() {
            return Err(io::Error::new(
                ErrorKind::Interrupted,
                "回合已取消，文件未替换",
            ));
        }
        replace()
    }
}
