//! 普通会话内的一次性只读协助。每个成员有独立模型上下文，只有主助手可以写入聊天历史。
//! 同一 Run 的补充邀请可以在主助手等待推理或工具时启动，不占第二个会话队列名额。
use super::TurnRunner;
use crate::{
    agent::{Agent, Policy, Temporary},
    model::ModelRef,
    runtime::{RunError, RunResult, RunService},
    session::MessageHistory,
    tools::PermissionMode,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::sync::Notify;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Invitation {
    members: Vec<Member>,
    #[serde(default)]
    pub(crate) background: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    agent_id: Option<i64>,
    #[serde(default)]
    role: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    task: String,
}

impl Invitation {
    pub(crate) fn validate(
        &self,
        service: &RunService,
        lead: i64,
        model: Option<&str>,
        mode: Option<PermissionMode>,
        previous: usize,
    ) -> RunResult<()> {
        if !service.managed() {
            return Err(RunError::invalid("邀请协助仅开放给管理端"));
        }
        if self.members.is_empty() || previous + self.members.len() > 6 {
            return Err(RunError::invalid("每轮可邀请 1 至 6 位成员，含中途追加"));
        }
        let mut chosen = HashSet::new();
        for member in &self.members {
            if member.task.chars().count() > 2000
                || member.role.chars().count() > 80
                || member.model.len() > 512
                || !chosen.insert((member.agent_id, member.role.trim(), &member.model))
            {
                return Err(RunError::invalid(
                    "请勿重复邀请。角色最多 80 字，分工最多 2000 字",
                ));
            }
            member.resolve(service, lead, model, mode)?;
        }
        Ok(())
    }
}

impl Member {
    /// 临时角色借用主助手的权限身份，不借用它的私有指令、记忆和其他模型连接。
    fn resolve(
        &self,
        service: &RunService,
        lead: i64,
        model: Option<&str>,
        mode: Option<PermissionMode>,
    ) -> RunResult<(Agent, Option<Temporary>)> {
        if mode == Some(PermissionMode::ReadOnly) || !service.store.tool_policy(lead)?.delegate_task
        {
            return Err(RunError::invalid("当前模式或主助手未允许委派子任务"));
        }
        let mut parent = service.store.agent(lead).map_err(RunError::agent)?;
        let prefs = &parent.settings.preferences;
        let (agent, role) = if let Some(id) = self.agent_id {
            let worker = service.store.agent(id).map_err(RunError::agent)?;
            if lead == id
                || !self.role.is_empty()
                || self.model != worker.settings.model
                || !prefs.permits_target(id, &worker.settings.model)
            {
                return Err(RunError::invalid(
                    "请选择主助手以外已授权的固定助手，模型需与当前设置一致",
                ));
            }
            (worker, None)
        } else {
            let role = Temporary {
                role: self.role.trim().into(),
                model: self.model.clone(),
                ..Default::default()
            };
            if role.role.is_empty() || !prefs.permits_role(&role) {
                return Err(RunError::invalid(
                    "请填写临时角色，并在主助手工具权限中允许临时助手和所选模型",
                ));
            }
            let settings = &mut parent.settings;
            if !role.model.is_empty() {
                settings.model.clone_from(&role.model);
            } else if let Some(model) = model {
                settings.model = model.into();
            }
            settings.name.clone_from(&role.role);
            settings.preferences = Default::default();
            settings.preferences.role.clone_from(&role.role);
            settings.instructions.clear();
            settings.memory.clear();
            (parent, Some(role))
        };
        if ModelRef::parse(&agent.settings.model).external_process()
            || !service
                .model
                .choices()
                .0
                .iter()
                .any(|item| item.id == agent.settings.model)
        {
            return Err(RunError::invalid("协助需要可用的非命令行模型"));
        }
        Ok((agent, role))
    }
}

#[derive(Default)]
pub(crate) struct Assistance {
    active: AtomicBool,
    closed: AtomicBool,
    added: Notify,
    settled: Notify,
}

impl Assistance {
    pub(crate) fn new(active: bool) -> Self {
        let state = Self::default();
        if active {
            state.wake();
        }
        state
    }
    pub(crate) fn wake(&self) {
        self.active.store(true, Ordering::Release);
        self.added.notify_one();
    }
    pub(crate) fn close(&self) -> bool {
        self.closed.store(true, Ordering::Release);
        self.added.notify_one();
        self.active.load(Ordering::Acquire)
    }
}

impl TurnRunner<'_> {
    /// 唤醒可以合并，实际分工从同事务保存的记录重建。恢复只继续未完成的只读咨询。
    pub(crate) async fn assist_members(
        &self,
        lead: &Agent,
        project: Option<i64>,
        question: &str,
    ) -> RunResult<()> {
        let mut jobs = FuturesUnordered::new();
        let mut started = HashSet::new();
        let mut closed = false;
        loop {
            if closed && jobs.is_empty() {
                return Ok(());
            }
            tokio::select! {
                _ = self.assistance.added.notified(), if !closed => {
                    closed = self.assistance.closed.load(Ordering::Acquire);
                    let rows = self.store.assistance(self.run_id)?;
                    for row in rows {
                        let id = row.id;
                        if (row.status != "queued" && row.status != "interrupted") || !started.insert(id) {
                            continue;
                        }
                        let member: Member = serde_json::from_value(row.member).map_err(RunError::invalid)?;
                        let text = json!({
                            "原问题": question, "本次补充": row.supplement, "你的分工": member.task
                        }).to_string();
                        jobs.push(self.collect_member(id, lead, project, member, text));
                    }
                }
                Some(result) = jobs.next(), if !jobs.is_empty() => {
                    result?;
                    self.assistance.settled.notify_one();
                    self.service.notify_changed(self.conversation_id, self.run_id);
                }
            }
        }
    }

    async fn collect_member(
        &self,
        id: i64,
        lead: &Agent,
        project: Option<i64>,
        member: Member,
        text: String,
    ) -> RunResult<()> {
        let result = self.consult(id, lead, project, &member, &text).await;
        if let Err(error) = &result
            && error.is::<super::Paused>()
        {
            return Err(RunError::Paused);
        }
        let result = result.map_err(|e| e.to_string());
        self.store
            .finish_assistant(self.run_id, id, result.as_deref().map_err(String::as_str))?;
        Ok(())
    }

    /// 与日常委派共用模型、文件访问与步骤审计。临时邀请始终关闭桌面、审批与再次委派。
    async fn consult(
        &self,
        id: i64,
        lead: &Agent,
        project: Option<i64>,
        member: &Member,
        text: &str,
    ) -> dogo_ai::Result<String> {
        let (agent, role) = member.resolve(
            self.service,
            lead.id,
            Some(&lead.settings.model),
            self.permission_mode(),
        )?;
        if !self.store.start_assistant(
            self.run_id,
            id,
            &agent.settings.name,
            &agent.settings.model,
        )? {
            return Err("协助状态已变化".into());
        }
        self.service
            .notify_changed(self.conversation_id, self.run_id);
        let project = project.map(|p| self.store.project(p)).transpose()?;
        let mut child = self.prepare(&agent, project.as_ref(), None)?;
        child
            .tools
            .inherit_async(lead.id, self.store.tool_policy(lead.id)?.read_file);
        child.tools.invitation_id = Some(id);
        child.tools.approvals = None;
        child.tools.temporary = role;
        child.ancestors.push(lead.id);
        child.max_depth = 1;
        child.instructions.push_str(concat!(
            "\n你受用户邀请进行本轮独立复核。优先按分工处理原问题和补充要求，无分工则独立回答。",
            "只读，不执行命令、操作桌面或再次委派。只收到本轮指定文字，不掌握其他历史或图片。",
            "简明给出结论、证据和不确定性。"
        ));
        self.run_turn(&mut child, &mut MessageHistory::default(), text)
            .await
    }

    pub(super) async fn wait_for_opinions(&self) -> RunResult<Vec<dogo_storage::AssistantRecord>> {
        if !self.assistance.active.load(Ordering::Acquire) {
            return Ok(vec![]);
        }
        loop {
            let mut rows = self.store.assistance(self.run_id)?;
            rows.retain(|r| !r.background);
            if rows
                .iter()
                .any(|r| r.status != "succeeded" && r.status != "failed")
            {
                self.assistance.settled.notified().await;
                continue;
            }
            return Ok(rows);
        }
    }

    /// 只有已应用的用户指令才能改变本步输入。后台意见留给用户查看，永不自动送进后续对话。
    pub(super) async fn joint_opinions(&self, lead: i64, model: &str) -> RunResult<Vec<Value>> {
        let through = self.steering.applied();
        let mut opinions = Vec::new();
        for row in self.wait_for_opinions().await? {
            if row.ordinal.is_none_or(|n| n > through as i64) {
                continue;
            }
            let member: Member = serde_json::from_value(row.member).map_err(RunError::invalid)?;
            let allowed = member
                .resolve(self.service, lead, Some(model), self.permission_mode())
                .is_ok();
            let mut opinion = json!({"成员": row.name,"分工":member.task,"补充序号":row.ordinal});
            if allowed && let Some(answer) = row.answer.as_deref() {
                let mut excerpt: String = answer.chars().take(4000).collect();
                if excerpt.len() < answer.len() {
                    excerpt.push_str("（已截取，完整原文见协助记录）");
                }
                opinion["意见"] = json!(excerpt);
            } else {
                opinion["状态"] = json!("协助失败或权限变化，没有可用意见");
            }
            opinions.push(opinion);
        }
        Ok(opinions)
    }
}
