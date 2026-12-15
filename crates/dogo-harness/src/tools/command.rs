//! 桌面回合独占审批通道。审批只引用服务端保存的命令，客户端不能替换参数。
use serde_json::{Value, json};
use std::{
    env, io,
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::oneshot,
    time::timeout,
};

const MAX_OUTPUT: usize = 32 * 1024;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// 只有完整匹配的目录查询可以免询问，直接运行固定程序及参数。
pub(super) fn directory_query(command: &str) -> Option<(&'static str, &'static [&'static str])> {
    match command {
        "pwd" => Some(("/bin/pwd", &[])),
        "ls" => Some(("/bin/ls", &[])),
        "ls -l" => Some(("/bin/ls", &["-l"])),
        "ls -a" => Some(("/bin/ls", &["-a"])),
        "ls -la" | "ls -al" => Some(("/bin/ls", &["-la"])),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct CommandGate {
    slot: Mutex<std::collections::BTreeMap<u64, Pending>>,
}

struct Pending {
    id: u64,
    command: String,
    directory: String,
    agent: i64,
    role: Option<String>,
    model: String,
    isolated: bool,
    background: bool,
    target: Option<String>,
    answer: Option<oneshot::Sender<Option<String>>>,
}

pub(super) struct Active<'a>(&'a CommandGate, u64);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.slot.lock().unwrap().remove(&self.1);
    }
}

impl CommandGate {
    pub(crate) fn progress(&self) -> Option<Value> {
        self.slot.lock().unwrap().values().min_by_key(|p|(p.answer.is_none(),p.id)).map(|p| {
            json!({
                "id": p.id, "command": p.command, "directory": p.directory,
                "pending": p.answer.is_some(),"agent_id":p.agent,"isolated":p.isolated,"background":p.background,"target":p.target,
                "temporary_role":p.role, "model":p.model,
            })
        })
    }

    pub(crate) fn decide(&self, id: u64, allow: bool, scope: &str) -> bool {
        self.slot
            .lock()
            .unwrap()
            .get_mut(&id)
            .and_then(|p| p.answer.take())
            .is_some_and(|tx| tx.send(allow.then(|| scope.to_owned())).is_ok())
    }

    pub(super) async fn request(
        &self,
        root: &str,
        command: &str,
        actor: &super::TurnTools,
        isolated: bool,
        background: bool,
        target: Option<String>,
    ) -> Result<(Active<'_>, String), String> {
        if command.trim().is_empty() || command.len() > 8192 {
            return Err("命令不能为空，长度上限为 8 KiB".into());
        }
        if command.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\t'))
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }) {
            return Err("命令包含不可显示的控制字符".into());
        }
        let (tx, rx) = oneshot::channel();
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.slot.lock().unwrap().insert(
            id,
            Pending {
                id,
                agent: actor.agent_id,
                role: actor.temporary.as_ref().map(|r| r.role.clone()),
                model: actor.model.clone(),
                isolated,
                background,
                target,
                command: command.into(),
                directory: root.into(),
                answer: Some(tx),
            },
        );
        let active = Active(self, id);
        match timeout(Duration::from_secs(300), rx).await {
            Ok(Ok(Some(scope))) => Ok((active, scope)),
            Ok(Ok(None)) => Err("用户拒绝了本次命令，未执行。请勿重试。".into()),
            _ => Err("审批超时或已取消，命令未执行".into()),
        }
    }
}

// 超过保留上限后仍需排空管道，否则子进程会阻塞在 write。
async fn capture(mut stream: impl AsyncRead + Unpin) -> io::Result<(String, bool)> {
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    let mut truncated = false;
    let mut tail = std::collections::VecDeque::with_capacity(MAX_OUTPUT / 2);
    loop {
        let n = stream.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        let keep = n.min(MAX_OUTPUT / 2 - data.len());
        data.extend_from_slice(&buffer[..keep]);
        tail.extend(buffer[keep..n].iter().copied());
        if tail.len() > MAX_OUTPUT / 2 {
            truncated = true;
            tail.drain(..tail.len() - MAX_OUTPUT / 2);
        }
    }
    if truncated {
        let marker = b"\n[... output omitted ...]\n";
        data.extend_from_slice(marker);
        tail.drain(..marker.len());
    }
    data.extend(tail);
    Ok((String::from_utf8_lossy(&data).into_owned(), truncated))
}

#[cfg(unix)]
use crate::cancellation::ProcessGroup;

/// 退出状态来自子进程。stdout 和 stderr 保留给模型及用户查看，不参与审批或重试判断。
#[derive(serde::Serialize)]
pub(super) struct CommandOutput {
    exit_code: Option<i32>,
    pub success: bool,
    stdout: String,
    stderr: String,
    truncated: bool,
}

#[cfg(unix)]
pub(super) async fn execute(
    root: &str,
    program: &str,
    args: &[&str],
    isolated: bool,
) -> Result<CommandOutput, String> {
    if crate::workspace::normalize_root(root)? != root {
        return Err("项目目录路径已经变化，请重新选择目录".into());
    }
    let mut process = if isolated {
        super::runtime::isolated(root, program)?
    } else {
        Command::new(program)
    };
    process.args(args).current_dir(root).env_clear();
    if isolated {
        process
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin")
            .env("HOME", root)
            .env("TMPDIR", root)
            .env("LANG", "en_US.UTF-8");
    } else {
        for name in ["HOME", "PATH", "TMPDIR", "LANG", "CARGO_HOME"] {
            if let Some(value) = env::var_os(name) {
                process.env(name, value);
            }
        }
    }
    run_process(process, None).await
}

#[cfg(unix)]
pub(super) async fn run_process(
    mut process: Command,
    input: Option<Vec<u8>>,
) -> Result<CommandOutput, String> {
    process
        .process_group(0)
        .kill_on_drop(true)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = process.spawn().map_err(|e| format!("无法启动命令：{e}"))?;
    let _group = ProcessGroup(child.id().ok_or("无法取得命令进程号")? as libc::pid_t);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut stdin = child.stdin.take();
    let upload = async move {
        use tokio::io::AsyncWriteExt;
        if let (Some(data), Some(mut pipe)) = (input, stdin.take()) {
            pipe.write_all(&data).await?;
        }
        Ok::<_, io::Error>(())
    };
    let output = async {
        let ((out, out_cut), (err, err_cut), ()) =
            tokio::try_join!(capture(stdout), capture(stderr), upload)?;
        let status = child.wait().await?;
        Ok::<_, io::Error>(CommandOutput {
            exit_code: status.code(),
            success: status.success(),
            stdout: out,
            stderr: err,
            truncated: out_cut || err_cut,
        })
    };
    timeout(Duration::from_secs(60), output)
        .await
        .map_err(|_| "命令执行超过 60 秒，已停止")?
        .map_err(|e| format!("读取命令结果失败：{e}"))
}

#[cfg(not(unix))]
pub(super) async fn execute(
    _: &str,
    _: &str,
    _: &[&str],
    _: bool,
) -> Result<CommandOutput, String> {
    Err("当前平台不支持 /bin/sh".into())
}

#[cfg(not(unix))]
pub(super) async fn run_process(_: Command, _: Option<Vec<u8>>) -> Result<CommandOutput, String> {
    Err("当前平台未启用外部执行".into())
}
