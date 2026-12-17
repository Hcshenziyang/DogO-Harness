//! 帮助查询与实际对话共用同一套进程隔离和超时清理。
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub(super) struct Process {
    pub command: Command,
    pub cwd: PathBuf,
}

pub(super) struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Process {
    pub fn new(program: &Path) -> dogo_ai::Result<Self> {
        let path = env::join_paths(
            std::iter::once(program.parent().unwrap().to_owned())
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )?;
        let cwd = env::temp_dir().join(format!("dogo-cli-{}", uuid::Uuid::new_v4()));
        let mut dir = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        dir.create(&cwd)?;
        let mut command = Command::new(program);
        command.current_dir(&cwd).env_clear().env("PATH", path);
        for key in [
            "HOME",
            "USER",
            "LANG",
            "TMPDIR",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
        ] {
            if let Some(v) = env::var_os(key) {
                command.env(key, v);
            }
        }
        #[cfg(unix)]
        command.process_group(0);
        Ok(Self { command, cwd })
    }

    pub async fn run(
        mut self,
        input: Option<&str>,
        timeout: Duration,
        limit: usize,
    ) -> dogo_ai::Result<Output> {
        let mut child = self
            .command
            .kill_on_drop(true)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        #[cfg(unix)]
        let _group = crate::cancellation::ProcessGroup(
            child.id().ok_or("无法取得 CLI 子进程号")? as libc::pid_t
        );
        let mut output = child.stdout.take().unwrap().take(limit as u64 + 1);
        let mut errors = child.stderr.take().unwrap();
        let mut stdout = vec![];
        let mut stderr = vec![];
        let status = tokio::time::timeout(timeout, async {
            let write = async {
                if let (Some(mut stdin), Some(text)) = (child.stdin.take(), input) {
                    // CLI 可能在读取提示词前就拒绝模型。仍需读完它返回的错误。
                    if let Err(error) = stdin.write_all(text.as_bytes()).await
                        && error.kind() != std::io::ErrorKind::BrokenPipe
                    {
                        return Err(error);
                    }
                }
                Ok::<_, std::io::Error>(())
            };
            let read = async {
                output.read_to_end(&mut stdout).await?;
                if stdout.len() > limit {
                    return Err(std::io::Error::other("CLI 输出超过大小限制"));
                }
                Ok(())
            };
            let diagnostic = async {
                // 只取少量诊断用于识别错误类型，不把原文写入任务记录。
                (&mut errors).take(8192).read_to_end(&mut stderr).await?;
                tokio::io::copy(&mut errors, &mut tokio::io::sink()).await
            };
            tokio::try_join!(write, read, diagnostic)?;
            child.wait().await
        })
        .await
        .map_err(|_| "命令行助手等待超时，已结束进程")??;
        Ok(Output {
            success: status.success(),
            stdout,
            stderr,
        })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.cwd);
    }
}
