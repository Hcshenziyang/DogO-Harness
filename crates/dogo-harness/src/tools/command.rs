//! 本地命令的参数校验、执行与输出限制。审批通道由所有工具共用。
use std::{env, io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

const MAX_OUTPUT: usize = 32 * 1024;

pub(super) fn validate(command: &str) -> Result<(), String> {
    if command.trim().is_empty() || command.len() > 8192 {
        return Err("命令不能为空，长度上限为 8 KiB".into());
    }
    if command.chars().any(|c| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err("命令包含不可显示的控制字符".into());
    }
    Ok(())
}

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
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct CommandOutput {
    exit_code: Option<i32>,
    pub success: bool,
    stdout: String,
    stderr: String,
    truncated: bool,
}

/// 管理端命令卡片展示原始进程字段。只解包明确失败且带有完整进程报告的结果，
/// 审批拒绝、启动失败等纯文本原因保持原样。此处不参与执行状态判断。
pub(crate) fn command_report(output: &str) -> Option<serde_json::Value> {
    let body: serde_json::Value = serde_json::from_str(output).ok()?;
    if body["status"] == dogo_agent::ToolStatus::Failed.as_str()
        && let Some(error) = body["error"].as_str()
        && let Ok(report) = serde_json::from_str::<CommandOutput>(error)
        && !report.success
    {
        return Some(serde_json::json!(report));
    }
    Some(body)
}

#[cfg(unix)]
pub(super) async fn execute(
    root: &str,
    program: &str,
    args: &[&str],
    isolated: bool,
) -> Result<CommandOutput, String> {
    if crate::workspace::normalize_root(root)? != root {
        return Err("工作目录路径已经变化，请重新选择目录".into());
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
