//! 第 1 站：接收一条消息。想跟着普通聊天走一遍，先看 run → admit。
//! 这里的 id 是会话 ID。一个会话能发很多条消息，每次新建任务都会得到自己的 run_id。
use super::{
    Reply, RunError, RunResult, RunService,
    handle::{RunHandle, RunRequest},
    queue::{TurnQueues, TurnWork},
};
use crate::agent::Policy;
use crate::events::{RunActor, RunEventKind, RunObservation, RunStatus};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::oneshot;

// ************************************************************************
// 一、用户发来了什么？程序先返回什么？
// ************************************************************************
pub(super) fn validate_key(key: &str) -> RunResult<()> {
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    {
        return Err(RunError::invalid("请求 ID 无效"));
    }
    Ok(())
}

/// 受理回执。拿到 run_id 就可以查进度，此时任务可能还在排队。
#[derive(Debug, serde::Serialize)]
pub struct Receipt {
    pub(crate) run_id: i64,
    pub(crate) duplicate: bool,
}

impl Receipt {
    pub(crate) fn new(run_id: i64, duplicate: bool) -> Self {
        Self { run_id, duplicate }
    }

    pub fn run_id(&self) -> i64 {
        self.run_id
    }

    pub fn duplicate(&self) -> bool {
        self.duplicate
    }
}

/// 恢复任务时可指定需要返工的内容。
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub(super) rework: Option<crate::store::Rework>,
}

impl Resume {
    pub fn new() -> Self {
        Self { rework: None }
    }

    pub fn rework(mut self, rework: crate::store::Rework) -> Self {
        self.rework = Some(rework);
        self
    }
}

/// 受理结果同时带回观察状态。重复请求会重新接到原运行，而不是创建新任务。
struct Admitted {
    receipt: Receipt,
    observation: Arc<RunObservation>,
}

/// 三种入口最终都走 submit。只有 Wait 需要把执行结果发回正在等待的调用方。
enum Submission {
    Background,          // 直接入队，后台执行。调用方不等结果。
    Wait(Reply),         // 入队后等待结果。调用方会阻塞直到任务完成或失败。
    Resume(i64, Resume), // 恢复指定的 run_id，可附带返工目标。
}

impl RunService {
    fn validate_workflow<'a>(
        &self,
        stages: impl IntoIterator<Item = &'a crate::agent::Stage>,
    ) -> RunResult<()> {
        let policy = self.require_workflow()?;
        for stage in stages {
            policy.validate_stage(stage).map_err(RunError::invalid)?;
        }
        Ok(())
    }

    // ************************************************************************
    // 二、选择入口。普通聊天从 run 开始读
    // ************************************************************************
    /// 统一提交入口。受理后立即返回句柄，任务按现有队列和授权规则继续执行。
    pub fn run(self: &Arc<Self>, id: i64, input: RunRequest) -> RunResult<RunHandle> {
        let admitted = self.admit_new(id, input, Submission::Background)?;
        let handle = RunHandle::new(
            Arc::clone(self),
            id,
            admitted.receipt.run_id,
            admitted.observation,
            admitted.receipt.duplicate,
        );
        self.dispatch();
        Ok(handle)
    }

    /// 接回已经受理的运行。运行中返回可等待句柄，已结束则只返回终态。
    pub fn attach(self: &Arc<Self>, chat: i64, run: i64) -> RunResult<RunHandle> {
        let observation =
            self.with_queues(|queues| self.existing_observation(queues, chat, run))?;
        Ok(RunHandle::new(
            Arc::clone(self),
            chat,
            run,
            observation,
            false,
        ))
    }

    /// 后台提交兼容入口。仍返回原有回执，不要求调用方持有句柄。
    pub fn enqueue(self: &Arc<Self>, id: i64, input: RunRequest) -> RunResult<Receipt> {
        self.submit(id, input, Submission::Background)
    }

    /// 等这一轮执行结束再回复。即使调用方中途断开，已受理的任务也会继续执行。当前主要测试使用。
    pub async fn chat(self: &Arc<Self>, id: i64, input: RunRequest) -> RunResult<Value> {
        // 建一条只回传一次结果的通道。tx 随任务交给 worker.rs，rx 留在这里等待。
        let (tx, rx) = oneshot::channel();
        let receipt = self.submit(id, input, Submission::Wait(tx))?;
        // 重复请求没有新任务来发送结果，直接告诉调用方原任务的编号。
        if receipt.duplicate {
            return Ok(json!(receipt));
        }
        // 对应 worker.rs 的 finish 里调用的 reply.send。等待期间不占用队列锁。
        rx.await
            .map_err(|_| RunError::Internal("会话任务中断".into()))?
    }

    /// 先从数据库取回原请求，再沿用旧 run_id 排队。恢复条件不满足时直接报错。
    pub fn resume(self: &Arc<Self>, chat: i64, run: i64, body: Resume) -> RunResult<Receipt> {
        let admitted = self.resume_admitted(chat, run, body)?;
        self.dispatch();
        Ok(admitted.receipt)
    }

    /// 恢复同一 Run，并返回新的运行句柄与观察周期。
    pub fn resume_run(self: &Arc<Self>, chat: i64, run: i64, body: Resume) -> RunResult<RunHandle> {
        let admitted = self.resume_admitted(chat, run, body)?;
        let handle = RunHandle::new(
            Arc::clone(self),
            chat,
            admitted.receipt.run_id,
            admitted.observation,
            false,
        );
        self.dispatch();
        Ok(handle)
    }

    fn resume_admitted(&self, chat: i64, run: i64, body: Resume) -> RunResult<Admitted> {
        let payload = tokio::task::block_in_place(|| self.store.resume_payload(chat, run))?
            .ok_or_else(|| {
                RunError::conflict("任务不可恢复，历史已变化或存在结果未知的操作，请先核对记录")
            })?;
        let input = serde_json::from_value(payload)
            .map_err(|_| RunError::conflict("缺少可恢复的原始请求"))?;
        self.with_queues(|queues| {
            self.admit(queues, chat, input, &[], Submission::Resume(run, body))
        })
    }

    // ************************************************************************
    // 三、先把任务放进队列，再尝试启动它
    // ************************************************************************
    /// 在队列锁内检查并登记请求。离开 with_queues 后，才调用 mod.rs 的 dispatch。
    fn submit(
        self: &Arc<Self>,
        id: i64,
        input: RunRequest,
        mode: Submission,
    ) -> RunResult<Receipt> {
        let admitted = self.admit_new(id, input, mode)?;
        self.dispatch();
        Ok(admitted.receipt)
    }

    /// 在队列锁外解码验证。恢复路径只读取已经落库的摘要，客户端不能直接提交摘要。
    fn admit_new(&self, id: i64, mut input: RunRequest, mode: Submission) -> RunResult<Admitted> {
        let images = super::images::decode(std::mem::take(&mut input.images))?;
        input.images = images.iter().map(|i| i.digest.clone()).collect();
        self.with_queues(|queues| self.admit(queues, id, input, &images, mode))
    }

    /// 同一会话里，请求 ID 和内容都相同就接回旧运行。同一个 ID 换了内容则报错。幂等。
    fn duplicate(
        &self,
        queues: &TurnQueues,
        id: i64,
        key: &str,
        request: &Value,
    ) -> RunResult<Option<Admitted>> {
        validate_key(key)?;
        if let Some((run_id, old)) = self.store.admission(id, key)? {
            if &old != request {
                return Err(RunError::conflict("请求 ID 已用于其他内容"));
            }
            let observation = self.existing_observation(queues, id, run_id)?;
            return Ok(Some(Admitted {
                receipt: Receipt::new(run_id, true),
                observation,
            }));
        }
        Ok(None)
    }

    fn existing_observation(
        &self,
        queues: &TurnQueues,
        chat: i64,
        run: i64,
    ) -> RunResult<Arc<RunObservation>> {
        match queues.observation(chat, run) {
            Some(observation) => Ok(observation),
            None => self.terminal_observation(chat, run),
        }
    }

    /// 已结束运行只恢复终态。等待方不能把当前会话快照误当成原运行结果。
    fn terminal_observation(&self, chat: i64, run: i64) -> RunResult<Arc<RunObservation>> {
        let records = self.store.run_records(chat, self.managed(), Some(run))?;
        let record = records
            .first()
            .ok_or_else(|| RunError::Missing("原运行不存在".into()))?;
        let status = RunStatus::from_storage(
            record["status"]
                .as_str()
                .ok_or_else(|| RunError::Internal("原运行状态缺失".into()))?,
        );
        if !status.is_terminal() {
            return Err(RunError::conflict("原运行仍在执行，但当前服务无法观察它"));
        }
        Ok(RunObservation::terminal(
            chat,
            run,
            status,
            record["error"].as_str().map(str::to_owned),
        ))
    }

    // ************************************************************************
    // 四、admit 具体做了哪些检查？
    // ************************************************************************
    /// 检查、创建运行记录和入队期间一直持有队列锁，避免两次提交同时通过重复检查。
    fn admit(
        &self,
        queues: &mut TurnQueues,
        id: i64,
        input: RunRequest,
        images: &[crate::store::ImageAttachment],
        mode: Submission,
    ) -> RunResult<Admitted> {
        if queues.restoring {
            return Err(RunError::conflict("正在恢复本地数据"));
        }
        // 第 1 步：保留整份请求供比对和恢复，实际执行时用去掉首尾空白的消息。
        if !self.local && input.permission_mode.is_some() {
            return Err(RunError::invalid("权限模式仅允许本地桌面端设置"));
        }
        let request = json!(&input);
        let message = input.message.trim();
        if request.to_string().len() > 64 * 1024 {
            return Err(RunError::invalid("文字与请求参数过长"));
        }
        let message = if message.is_empty() && !input.images.is_empty() {
            "请查看所附图片。"
        } else {
            message
        };
        if message.is_empty() {
            return Err(RunError::invalid("请输入消息"));
        }

        // 恢复任务本来就要复用旧记录，所以跳过普通提交的去重检查。
        if !matches!(mode, Submission::Resume(..))
            && let Some(key) = input.request_id.as_deref()
            && let Some(admitted) = self.duplicate(queues, id, key, &request)?
        {
            return Ok(admitted);
        }
        // 第 2 步：确定这个会话由谁回答。没有点名助手时，用会话的默认助手。
        let info = self.store.info(id)?;
        if info.archived {
            return Err(RunError::conflict("请先恢复已归档的会话"));
        }
        if info.parent_conversation_id.is_some() {
            return Err(RunError::conflict("子任务会话仅供查看"));
        }
        let agent_id = match input.agent_id {
            Some(id) => self.store.agent(id).map_err(RunError::agent)?.id,
            None => info.default_agent_id,
        };
        // 如果用户临时换了模型，先确认模型可选，也支持指定的思考档位。
        if let Some(inference) = &input.inference {
            let (models, _) = self.model.choices();
            if !models.iter().any(|m| m.id == inference.model)
                || (!inference.effort.is_empty()
                    && !self
                        .model
                        .capabilities(&inference.model)
                        .0
                        .contains(&inference.effort))
            {
                return Err(RunError::invalid("本轮模型或思考档位不可用，请重新选择"));
            }
        }
        if !input.images.is_empty() {
            let agent = self.store.agent(agent_id).map_err(RunError::agent)?;
            let model = input
                .inference
                .as_ref()
                .map(|i| i.model.as_str())
                .unwrap_or(&agent.settings.model);
            if self.image_mode(model).is_none() {
                return Err(RunError::invalid(
                    "当前模型无法处理图片，请切换到视觉模型或支持图片工具的模型",
                ));
            }
        }
        // 第 3 步：只有明确要求协作时，才在这里检查流程配置和委派权限。
        let workflow = if input.workflow {
            self.require_workflow()?;
            let agent = self.store.agent(agent_id).map_err(RunError::agent)?;
            let plan = agent.settings.preferences.plan();
            if plan.is_none() || !self.store.tool_policy(agent_id)?.delegate_task {
                return Err(RunError::invalid("请为接收助手配置协作流程并开启委派权限"));
            }
            if let Some(crate::agent::Workflow::Fixed(stages)) = &plan {
                self.validate_workflow(stages)?;
            }
            plan
        } else {
            None
        };
        let mut resume_flow = false;
        if let Some(group) = &input.assistance {
            if input.workflow {
                return Err(RunError::invalid("编排任务不支持临时邀请"));
            }
            group.validate(
                self,
                agent_id,
                input.inference.as_ref().map(|x| x.model.as_str()),
                input.permission_mode,
                0,
            )?;
        }
        if let Submission::Resume(run, _) = mode {
            let nodes = self.store.nodes(run)?;
            if !nodes.is_empty() {
                self.validate_workflow(nodes.iter().map(|node| &node.stage))?;
                resume_flow = true;
            }
        }

        // 第 4 步：确定工作目录并检查全局未完成数量。审批通道在取得 run_id 后创建。
        let waiting = matches!(&mode, Submission::Wait(_));
        let workspace_id = self.resolve_workspace(info.project_id, input.workspace_id, false)?;
        if queues.full() {
            return Err(RunError::Full);
        }
        // 第 5 步：恢复时重新启用旧记录，新消息则先写入数据库，取得新的 run_id。
        let (run_id, reply, steering) = match mode {
            Submission::Resume(run, options) => {
                let steering = self.store.steering(run)?;
                if queues.contains(id) || !self.store.requeue(id, run, options.rework.as_ref())? {
                    return Err(RunError::conflict("请等待当前会话空闲并检查任务状态"));
                }
                (run, None, Some(steering))
            }
            mode => {
                let run = self.store.create_run_with_images(
                    id,
                    agent_id,
                    workspace_id,
                    message,
                    &request,
                    images,
                )?;
                let reply = if let Submission::Wait(reply) = mode {
                    Some(reply)
                } else {
                    None
                };
                (run, reply, None)
            }
        };
        let observation = self.publish_work(
            queues,
            id,
            info.project_id,
            run_id,
            agent_id,
            workspace_id,
            input.clone(),
            message,
            workflow,
            resume_flow,
            steering,
            waiting,
            reply,
        );
        Ok(Admitted {
            receipt: Receipt::new(run_id, false),
            observation,
        })
    }

    // 只发布已提交的任务。普通对话、恢复和会话投递共用此处的审批与观察通道。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn publish_work(
        &self,
        queues: &mut TurnQueues,
        id: i64,
        project: Option<i64>,
        run_id: i64,
        agent_id: i64,
        workspace_id: Option<i64>,
        input: RunRequest,
        message: &str,
        workflow: Option<crate::agent::Workflow>,
        resume_flow: bool,
        restored_steering: Option<Vec<(String, Vec<String>)>>,
        waiting: bool,
        reply: Option<Reply>,
    ) -> Arc<RunObservation> {
        let observation = RunObservation::new(id, run_id, Some(self.events.clone()));
        let approvals = (self.managed() && !waiting)
            .then(|| Arc::new(crate::tools::ApprovalGate::observed(observation.observer())));
        // 第 6 步：把执行需要的数据装进 TurnWork。助手的详细设置等轮到它时再读。
        let work = TurnWork {
            // 后台追加不产生引导消息。恢复时即使引导列表为空，也要检查未完成的协助。
            assistance: super::turn::Assistance::new(
                input.assistance.is_some() || restored_steering.is_some(),
            ),
            running_model: Default::default(),
            permission_mode: input
                .permission_mode
                .map(crate::tools::LivePermissionMode::new),
            run_id,
            resume_flow,
            workspace_id,
            workflow,
            inference: input.inference,
            agent_id,
            share_images_with: input.share_images_with,
            images: input.images,
            message: message.to_owned(),
            cancel: Default::default(),
            partial: Default::default(),
            commentary: Default::default(),
            steering: crate::session::Steering::new(restored_steering.unwrap_or_default()),
            approvals,
            observation: Arc::clone(&observation),
        };
        // 下一站是 queue.rs 的 push。这里只排队，返回 run 后才触发调度。
        queues.push(id, project.unwrap_or_default(), work, reply);
        observation.publish(
            Some(RunActor::new(agent_id, false, None)),
            RunEventKind::Queued,
        );
        observation
    }
}
