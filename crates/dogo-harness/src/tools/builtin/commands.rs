//! 前台命令和后台服务共用审批与授权复核。待用户确认后不沿用此前读出的权限。
use super::{Access, Builtin, Call, Effect, Output, strings};
use crate::tools::{ToolSnapshot, TurnTools, approval::Approval, command, guest};
use serde::Deserialize;

pub(super) const RUN_COMMAND: Builtin = Builtin {
    name: "run_command",
    access: Access::Command,
    effect: Effect::Command,
    description: "在当前项目目录执行本地命令，按用户的工具权限审批，60 秒超时。用户拒绝后不要重试。",
    parameters: |_| strings(&["command"]),
    invoke: |cx| Box::pin(cx.command(false)),
};

pub(super) const START_SERVICE: Builtin = Builtin {
    name: "start_service",
    access: Access::Service,
    effect: Effect::StartService,
    description: "用户明确要求持续运行服务时申请启动后台终端。将在回合结束后继续运行，需单独审批。",
    parameters: |_| strings(&["command"]),
    invoke: |cx| Box::pin(cx.command(true)),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunCommand {
    command: String,
}

pub(super) const SERVICE_OUTPUT: Builtin = Builtin {
    name: "service_output",
    access: Access::Service,
    effect: Effect::Other,
    description: "获取本轮启动的服务状态与最近输出。",
    parameters: |_| strings(&["id"]),
    invoke: |cx| Box::pin(cx.service("read")),
};

pub(super) const STOP_SERVICE: Builtin = Builtin {
    name: "stop_service",
    access: Access::Service,
    effect: Effect::StopService,
    description: "停止本轮启动的后台服务及其子进程。",
    parameters: |_| strings(&["id"]),
    invoke: |cx| Box::pin(cx.service("stop")),
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Session {
    id: String,
}

impl Call<'_> {
    async fn service(self, action: &str) -> Result<Output, String> {
        let input: Session = self.parse()?;
        let data = self.tools.sessions.control(
            self.tools.project.ok_or("项目不可用")?,
            &input.id,
            Some((self.tools.agent_id, self.run_id)),
            action,
            "",
        )?;
        Ok(Output::text(data.to_string()))
    }
    async fn command(self, background: bool) -> Result<Output, String> {
        let RunCommand { command } = self.parse()?;
        self.tools
            .run_command(
                self.snapshot,
                self.step,
                self.run_id,
                command,
                background,
                self.approval_rule,
            )
            .await
    }
}

impl TurnTools {
    async fn run_command(
        &self,
        snapshot: &ToolSnapshot,
        step: i64,
        run_id: i64,
        command: String,
        background: bool,
        approval_rule: Option<&str>,
    ) -> Result<Output, String> {
        command::validate(&command)?;
        let (root, gate) = snapshot
            .command_root
            .as_deref()
            .zip(self.approvals.as_deref())
            .ok_or("本次请求没有可用的已授权工具 run_command")?;
        let current = self.effective_policy().map_err(|e| e.to_string())?;
        if !current.run_command {
            return Err("命令权限已关闭".into());
        }
        let (project, workspace) = self.workspace.ok_or("目录未关联")?;
        let rules = self
            .store
            .project_rules(self.agent_id, self.project)
            .map_err(|e| e.to_string())?;
        let preset = command::directory_query(&command)
            .filter(|_| snapshot.auto_directory_queries && current.auto_directory_queries);
        let listed = rules.allow_commands.contains(&command);
        let external = !rules.execution.is_empty();
        if external
            && (background
                || !current.read_file
                || snapshot.source().is_none()
                || self.parent.is_some())
        {
            return Err("外部执行要求主助手已授权读取文件，仅支持单次前台命令".into());
        }
        let isolated = external || self.isolated.is_some() || rules.sandbox || listed;
        let grant = crate::store::Grant {
            run: run_id,
            agent: self.agent_id,
            project,
            workspace,
            command: &command,
            isolated,
        };
        // 命中策略的 ask 也使用这张命令卡，保留目标、传输清单和隔离提示。
        let automatic_scope = if external || background || approval_rule.is_some() {
            None
        } else if preset.is_some() {
            Some("directory".to_owned())
        } else if listed {
            Some("allowlist".to_owned())
        } else {
            self.store
                .temporary_grant(&grant)
                .map_err(|e| e.to_string())?
        };
        let (_active, scope, automatic) = if let Some(scope) = automatic_scope {
            (None, scope, true)
        } else {
            let target = external.then(|| {
                format!(
                    "{} · 发送文件 [{}]",
                    rules.execution,
                    rules.transfer.join("、")
                )
            });
            let Some((active, scope)) = gate
                .request(
                    self,
                    step,
                    Approval::Command {
                        command: &command,
                        directory: root,
                        isolated,
                        background,
                        target,
                    },
                    approval_rule,
                )
                .await?
            else {
                return Ok(Output::superseded());
            };
            (Some(active), scope, false)
        };
        if self.cancel.is_cancelled() {
            return Err("回合已取消，命令未执行".into());
        }
        if !self.attached().map_err(|e| e.to_string())? {
            return Err("工作空间已解除关联，命令未执行".into());
        }
        let latest = self.effective_policy().map_err(|e| e.to_string())?;
        if !latest.run_command {
            return Err("命令权限已关闭".into());
        }
        if latest.revision != current.revision
            || self
                .store
                .project_rules(self.agent_id, self.project)
                .map_err(|e| e.to_string())?
                .revision
                != rules.revision
        {
            return Err("审批期间权限发生变化，命令未执行".into());
        }
        if self.superseded.is_cancelled() {
            return Ok(Output::superseded());
        }
        if !automatic && scope != "once" {
            self.store
                .grant_command(&grant, &scope)
                .map_err(|e| e.to_string())?;
        }
        self.store
            .start_approved_tool(step, automatic, &scope, Some(isolated))
            .map_err(|e| e.to_string())?;
        if external {
            if !latest.read_file {
                return Err("读取权限已撤销".into());
            }
            return guest::execute(root, &rules, &command)
                .await
                .map(Output::command);
        }
        if background {
            return self
                .sessions
                .start(
                    self.store.clone(),
                    crate::tools::TerminalStart {
                        project,
                        workspace,
                        agent: self.agent_id,
                        run: Some(run_id),
                        root,
                        command: &command,
                        isolated,
                    },
                )
                .map(|v| Output::text(v.to_string()));
        }
        let shell_args = ["-c", command.as_str()];
        let (program, args) = preset.unwrap_or(("/bin/sh", &shell_args));
        command::execute(root, program, args, isolated)
            .await
            .map(Output::command)
    }
}
