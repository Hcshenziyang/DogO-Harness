//! 前台命令和后台服务共用审批与授权复核。待用户确认后不沿用此前读出的权限。
use super::{Access, Builtin, Call, Effect, Output, strings};
use crate::tools::{
    PermissionMode, SUPERSEDED, approval::Approval, command, guest, outcome::fatal,
};
use dogo_agent::ToolError;
use serde::Deserialize;

pub(super) const RUN_COMMAND: Builtin = Builtin {
    name: "run_command",
    access: Access::Command,
    effect: Effect::Command,
    description: "在本轮工作目录执行本地命令，按用户的工具权限审批，60 秒超时。用户拒绝后不要重试。单项查询请用一条独立命令，例如 pwd 查路径、ls -la 列目录、git branch -a 同时列出本地和远端跟踪分支并用 * 标出当前项。变更操作与核对分开执行，不拼接额外的环境检查、状态、日志或重定向。已有明确阻碍时报告事实与影响，不强制覆盖。",
    parameters: |snapshot| {
        let mut schema = strings(&["command"]);
        if snapshot.workspace_trust {
            schema["properties"]["host_access"] = serde_json::json!({
                "type":"boolean",
                "description":"默认在工作区沙箱执行。需要联网、访问工作区外文件或系统服务时，设为 true 申请一次宿主执行。沙箱受限后只申请未完成的操作，避免重复副作用。"
            });
        }
        schema
    },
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
    #[serde(default)]
    host_access: bool,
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
    async fn service(self, action: &str) -> Result<Output, ToolError> {
        let input: Session = self.parse()?;
        let data = self
            .tools
            .sessions
            .control(
                self.tools.project,
                &input.id,
                Some((self.tools.agent_id, self.run_id)),
                action,
            )
            .map_err(ToolError::failed)?;
        Ok(Output::Text(data.to_string()))
    }
    async fn command(self, background: bool) -> Result<Output, ToolError> {
        let RunCommand {
            command,
            host_access,
        } = self.parse()?;
        let Self {
            tools,
            snapshot,
            step,
            run_id,
            approval_rule,
            ..
        } = self;
        command::validate(&command).map_err(ToolError::not_executed)?;
        let (root, gate) = snapshot
            .command_root
            .as_deref()
            .zip(tools.approvals.as_deref())
            .ok_or_else(|| ToolError::not_executed("本次请求没有可用的已授权工具 run_command"))?;
        let mode = self.mode();
        let current = tools.policy_at(mode).map_err(fatal)?;
        if !current.run_command {
            return Err(ToolError::not_executed("命令权限已关闭"));
        }
        let workspace = tools
            .workspace
            .as_ref()
            .ok_or_else(|| ToolError::not_executed("目录未关联"))?
            .id;
        let rules = tools.store.execution_rules(tools.agent_id).map_err(fatal)?;
        let preset = command::directory_query(&command)
            .filter(|_| snapshot.auto_directory_queries && current.auto_directory_queries);
        let listed = rules.allow_commands.contains(&command);
        let external = !rules.execution.is_empty();
        let delegated = snapshot.command_target.as_ref();
        if (tools.isolation.is_some() || delegated.is_some())
            && (background
                || host_access
                || external
                || mode != Some(PermissionMode::Workspace)
                || !current.read_file
                || !snapshot.exposes("read_file")
                || !delegated.is_some_and(|t| t.workspace == root && t.active(tools, run_id)))
        {
            return Err(ToolError::not_executed(
                "独立命令仅能在当前授权的工作区副本前台执行，不能使用宿主、后台或外部目标",
            ));
        }
        if external && (background || !current.read_file || snapshot.source().is_none()) {
            return Err(ToolError::not_executed(
                "外部执行要求已授权读取文件，仅支持单次前台命令",
            ));
        }
        let workspace_command = mode == Some(PermissionMode::Workspace) && !external && !background;
        let forced_isolation = rules.sandbox || listed;
        // 完全放行的普通宿主命令已在宿主运行，模型沿用上轮参数时无需再申请。
        // 强制隔离、外部执行和后台服务仍按原策略复核。
        let host_access = host_access
            && !(mode == Some(PermissionMode::Full)
                && !external
                && !background
                && !forced_isolation);
        if host_access && (!workspace_command || !snapshot.workspace_trust || forced_isolation) {
            return Err(ToolError::not_executed("当前执行策略不允许申请宿主执行"));
        }
        // 普通失败不重放命令。宿主执行是独立调用，不复用临时授权。
        let isolated = (workspace_command && !host_access) || external || forced_isolation;
        let trusted = workspace_command
            && !host_access
            && current.read_file
            && current.write_file
            && snapshot.can_write();
        let grant = crate::store::Grant {
            run: run_id,
            agent: tools.agent_id,
            workspace,
            command: &command,
            isolated,
        };
        // 命中策略的 ask 也使用这张命令卡，保留目标、传输清单和隔离提示。
        let automatic_scope = if background || external || host_access || approval_rule.is_some() {
            None
        } else if mode == Some(PermissionMode::Full) {
            Some("full".to_owned())
        } else if trusted {
            Some("trusted_workspace".to_owned())
        } else if delegated.is_some() || workspace_command || mode == Some(PermissionMode::Manual) {
            None
        } else if preset.is_some() {
            Some("directory".to_owned())
        } else if listed {
            Some("allowlist".to_owned())
        } else {
            tools.store.temporary_grant(&grant).map_err(fatal)?
        };
        let (_active, scope, automatic) = if let Some(scope) = automatic_scope {
            (None, scope, true)
        } else {
            let target = delegated.map(|target| target.description()).or_else(|| {
                external.then(|| {
                    format!(
                        "{} · 发送文件 [{}]",
                        rules.execution,
                        rules.transfer.join("、")
                    )
                })
            });
            let (active, scope) = gate
                .request(
                    &self,
                    Approval::Command {
                        command: &command,
                        directory: root,
                        isolated,
                        background,
                        host_access,
                        target,
                    },
                )
                .await?;
            (Some(active), scope, false)
        };
        let recheck = || {
            if tools.cancel.is_cancelled() {
                return Err(ToolError::not_executed("回合已取消，命令未执行"));
            }
            if !tools.attached().map_err(fatal)? {
                return Err(ToolError::not_executed("工作空间已解除关联，命令未执行"));
            }
            let active_mode = self.mode();
            let latest = tools.policy_at(active_mode).map_err(fatal)?;
            if !latest.run_command {
                return Err(ToolError::not_executed("命令权限已关闭"));
            }
            if mode != active_mode
                || latest.revision != current.revision
                || tools
                    .store
                    .execution_rules(tools.agent_id)
                    .map_err(fatal)?
                    .revision
                    != rules.revision
                || delegated.is_some_and(|t| !latest.read_file || !t.active(tools, run_id))
            {
                return Err(ToolError::not_executed("审批期间权限发生变化，命令未执行"));
            }
            if tools.superseded.is_cancelled() {
                return Err(ToolError::not_executed(SUPERSEDED));
            }
            Ok(latest)
        };
        let latest = recheck()?;
        // 不在等待审批时复制文件。构建期间也可能撤权、暂停或改派，启动前再次复核。
        let copy = if delegated.is_some() {
            let copy = tokio::task::block_in_place(|| tools.command_copy())
                .map_err(ToolError::not_executed)?;
            recheck()?;
            Some(copy)
        } else {
            None
        };
        if !automatic && scope != "once" {
            tools
                .store
                .grant_command(&grant, &scope, current.revision, rules.revision)
                .map_err(|error| match error {
                    rusqlite::Error::QueryReturnedNoRows => {
                        ToolError::not_executed("授权已变化，命令未执行")
                    }
                    other => fatal(other),
                })?;
        }
        tools
            .store
            .start_approved_tool(step, automatic, &scope, Some(isolated))
            .map_err(fatal)?;
        if external {
            if !latest.read_file {
                return Err(ToolError::not_executed("读取权限已撤销"));
            }
            return guest::execute(root, &rules, &command)
                .await
                .map(Output::Command)
                .map_err(ToolError::failed);
        }
        if background {
            return tools
                .sessions
                .start(
                    tools.store.clone(),
                    crate::tools::TerminalStart {
                        project: tools.project,
                        workspace,
                        agent: tools.agent_id,
                        run: Some(run_id),
                        root,
                        command: &command,
                        isolated,
                    },
                )
                .map(|v| Output::Text(v.to_string()))
                .map_err(ToolError::failed);
        }
        let shell_args = ["-c", command.as_str()];
        let (program, args) = preset.unwrap_or(("/bin/sh", &shell_args));
        let root = copy.as_ref().map_or(root, |copy| copy.root.as_str());
        command::execute(root, program, args, isolated)
            .await
            .map(Output::Command)
            .map_err(ToolError::failed)
    }
}
