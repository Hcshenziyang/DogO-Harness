//! 执行层负责清理子进程，与存储层共用写入取消信号。
pub(crate) use dogo_storage::cancellation::RunCancellation;

#[cfg(unix)]
pub(crate) struct ProcessGroup(pub(crate) libc::pid_t);

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // 仅清理本次命令独立创建的进程组。停止回合时执行 future 会直接被丢弃。
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}
