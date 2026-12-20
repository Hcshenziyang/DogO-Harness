//! PTY 进程共用项目边界、输出缓冲、授权复核和进程组回收。手动启动与输入由终端插件接入。
use super::runtime;
use crate::store::SqliteStore;
use crate::workspace::normalize_root;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{ErrorKind, Read, Write},
    os::fd::FromRawFd,
    os::unix::process::CommandExt,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{process::Command, sync::oneshot};

const CAPACITY: usize = 128 * 1024;

/// 手动终端和模型启动的服务共享会话边界。run 只在后者存在，按助手和工作目录复核权限。
pub struct TerminalStart<'a> {
    pub project: Option<i64>,
    pub workspace: i64,
    pub agent: i64,
    pub run: Option<i64>,
    pub root: &'a str,
    pub command: &'a str,
    pub isolated: bool,
}

#[derive(Default)]
pub struct Sessions(Mutex<BTreeMap<String, Arc<Mutex<Session>>>>);
struct Session {
    project: Option<i64>,
    workspace: i64,
    agent: i64,
    run: Option<i64>,
    root: String,
    command: String,
    started: Instant,
    isolated: bool,
    output: VecDeque<u8>,
    offset: usize,
    stop: Option<oneshot::Sender<()>>,
    input: Option<File>,
    status: String,
    exit_code: Option<i32>,
}

impl Session {
    fn snapshot(&self, id: &str, output: bool) -> Value {
        let mut data = json!({"id":id,"agent_id":self.agent,"workspace_id":self.workspace,"run_id":self.run,
            "command":self.command,"root":self.root,"isolated":self.isolated,"status":self.status,"exit_code":self.exit_code,
            "bytes":self.offset,"truncated":self.offset>self.output.len(),"elapsed":self.started.elapsed().as_secs()});
        if output {
            data["output"] = json!(String::from_utf8_lossy(
                &self.output.iter().copied().collect::<Vec<_>>()
            ));
        }
        data
    }
    fn drain(&mut self, master: &mut File) {
        let mut buf = [0u8; 8192];
        for _ in 0..32 {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(len) => {
                    self.offset += len;
                    self.output.extend(&buf[..len]);
                    if self.output.len() > CAPACITY {
                        self.output.drain(..self.output.len() - CAPACITY);
                    }
                }
            }
        }
    }
}

impl Sessions {
    pub(crate) fn has_live_process(&self, agent: Option<i64>, project: Option<i64>) -> bool {
        self.0.lock().unwrap().values().any(|session| {
            let session = session.lock().unwrap();
            agent.is_none_or(|id| id == session.agent)
                && project.is_none_or(|id| Some(id) == session.project)
                && matches!(session.status.as_str(), "running" | "stopping")
        })
    }

    pub fn list(&self, project: Option<i64>) -> Value {
        let mut items = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(id, s)| {
                let s = s.lock().unwrap();
                (s.project == project).then(|| s.snapshot(id, false))
            })
            .collect::<Vec<_>>();
        items.sort_by_key(|x| x["elapsed"].as_u64());
        json!({"sessions":items})
    }

    /// 输入与普通进程控制分开，模型工具和后台进程接口都不能发送按键。
    pub fn write_input(
        &self,
        project: Option<i64>,
        id: &str,
        input: &str,
    ) -> Result<Value, String> {
        let sessions = self.0.lock().unwrap();
        let mut s = sessions.get(id).ok_or("找不到终端")?.lock().unwrap();
        if project != s.project {
            return Err("当前任务无此终端".into());
        }
        if input.len() > 4096 {
            return Err("输入超过 4096 字节".into());
        }
        s.input
            .as_mut()
            .ok_or("终端已关闭")?
            .write_all(input.as_bytes())
            .map_err(|e| format!("输入未完整送达：{e}"))?;
        Ok(s.snapshot(id, true))
    }

    pub fn control(
        &self,
        project: Option<i64>,
        id: &str,
        owner: Option<(i64, i64)>,
        action: &str,
    ) -> Result<Value, String> {
        let mut sessions = self.0.lock().unwrap();
        let entry = sessions.get(id).ok_or("找不到终端")?.clone();
        let mut s = entry.lock().unwrap();
        if project != s.project
            || owner.is_some_and(|(agent, run)| s.agent != agent || s.run != Some(run))
        {
            return Err("当前任务无此终端".into());
        }
        match action {
            "read" => {}
            "stop" => {
                if let Some(tx) = s.stop.take() {
                    s.status = "stopping".into();
                    let _ = tx.send(());
                }
            }
            "forget" if s.input.is_none() => {
                sessions.remove(id);
            }
            _ => return Err("操作无效或终端仍在运行".into()),
        }
        Ok(s.snapshot(id, true))
    }

    pub(crate) async fn shutdown(&self) {
        for entry in self.0.lock().unwrap().values() {
            if let Some(stop) = entry.lock().unwrap().stop.take() {
                let _ = stop.send(());
            }
        }
        for _ in 0..50 {
            if self
                .0
                .lock()
                .unwrap()
                .values()
                .all(|s| s.lock().unwrap().input.is_none())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }

    pub fn start(&self, store: SqliteStore, launch: TerminalStart<'_>) -> Result<Value, String> {
        let TerminalStart {
            project,
            workspace,
            agent,
            run,
            root,
            command,
            isolated,
        } = launch;
        if normalize_root(root)? != root
            || command.trim().is_empty()
            || command.len() > 8192
            || command.contains('\0')
        {
            return Err("命令或工作目录无效".into());
        }
        let mut table = self.0.lock().unwrap();
        if table
            .values()
            .filter(|s| s.lock().unwrap().input.is_some())
            .count()
            >= 8
        {
            return Err("最多同时运行 8 个终端".into());
        }
        if table.len() >= 64
            && let Some(id) = table
                .iter()
                .find(|(_, s)| s.lock().unwrap().input.is_none())
                .map(|(id, _)| id.clone())
        {
            table.remove(&id);
        }
        let (mut master, slave) = pty().map_err(|e| e.to_string())?;
        let mut process = if isolated {
            runtime::isolated(root, "/bin/sh")?
        } else {
            Command::new("/bin/sh")
        };
        process
            .arg("-c")
            .arg(command)
            .current_dir(root)
            .env_clear()
            .env(
                "PATH",
                "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin",
            )
            .env(
                "HOME",
                if isolated {
                    root.to_string()
                } else {
                    std::env::var("HOME").unwrap_or_else(|_| root.into())
                },
            )
            .env("TMPDIR", root)
            .env("TERM", "dumb")
            .env("LANG", "en_US.UTF-8")
            .kill_on_drop(true)
            .stdin(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
            .stdout(Stdio::from(slave.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(slave));
        // Only async-signal-safe syscalls in the child between fork and exec.
        unsafe {
            process.as_std_mut().pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = process.spawn().map_err(|e| format!("终端启动失败：{e}"))?;
        let group = child.id().ok_or("无法取得进程组")? as i32;
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, mut rx) = oneshot::channel();
        let entry = Arc::new(Mutex::new(Session {
            project,
            workspace,
            agent,
            run,
            root: root.into(),
            command: command.into(),
            started: Instant::now(),
            isolated,
            output: VecDeque::new(),
            offset: 0,
            stop: Some(tx),
            input: Some(master.try_clone().map_err(|e| e.to_string())?),
            status: "running".into(),
            exit_code: None,
        }));
        let receipt = entry.lock().unwrap().snapshot(&id, false);
        table.insert(id, entry.clone());
        tokio::spawn(async move {
            let mut check = Instant::now();
            let mut tick = tokio::time::interval(Duration::from_millis(60));
            let (status, code) = loop {
                tokio::select! {
                    _=&mut rx=>break ("stopped",None),
                    done=child.wait()=>break ("exited",done.ok().and_then(|s|s.code())),
                    _=tick.tick()=>{
                        entry.lock().unwrap().drain(&mut master);
                        if check.elapsed()>Duration::from_secs(1){
                            check=Instant::now();
                            let ok=tokio::task::block_in_place(||{
                                store.tool_policy(agent).is_ok_and(|p|p.run_command) &&
                                store.execution_rules(agent).is_ok_and(|p|p.execution.is_empty() && (isolated||!p.sandbox)) &&
                                store.available_workspaces(project).is_ok_and(|ws|ws.iter().any(|w|w.id==workspace && w.root==entry.lock().unwrap().root))
                            });
                            if !ok{break ("revoked",None)}
                        }
                    }
                }
            };
            // The process owns a fresh session. Reap its remaining descendants on exit.
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
            let _ = child.wait().await;
            let mut s = entry.lock().unwrap();
            s.drain(&mut master);
            s.input = None;
            s.stop = None;
            s.status = status.into();
            s.exit_code = code;
        });
        Ok(receipt)
    }
}

fn pty() -> std::io::Result<(File, File)> {
    let (mut primary, mut secondary) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 32,
        ws_col: 120,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // Both returned descriptors are newly owned. Drop closes them on every error path.
    unsafe {
        if libc::openpty(
            &mut primary,
            &mut secondary,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let pair = (File::from_raw_fd(primary), File::from_raw_fd(secondary));
        for fd in [primary, secondary] {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        if libc::fcntl(primary, libc::F_SETFL, libc::O_NONBLOCK) < 0 {
            return Err(ErrorKind::Other.into());
        }
        Ok(pair)
    }
}
