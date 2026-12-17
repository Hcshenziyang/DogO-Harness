//! 受理边界。重放检查、工作目录解析、持久化和加入队列在同一把锁内完成。
use super::{
    Reply, RunError, RunResult, RunService,
    queue::{TurnQueues, TurnWork},
};
use crate::agent::Policy;
use crate::model::ModelRef;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::oneshot;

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

/// Only affects the receiving assistant for one turn, never its collaborators.
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Inference {
    pub(super) model: String,
    #[serde(default)]
    pub(super) effort: String,
    #[serde(default)]
    pub(super) quick: bool,
}

#[derive(serde::Serialize)]
pub struct Receipt {
    pub(super) run_id: i64,
    pub(super) duplicate: bool,
}

/// 请求同时用于持久化和恢复。临时推理选项仅对本轮接收助手有效。
#[derive(Deserialize, serde::Serialize)]
pub struct ChatInput {
    pub(super) request_id: Option<String>,
    pub(super) inference: Option<Inference>,
    #[serde(default)]
    pub(super) workflow: bool,
    pub(super) workspace_id: Option<i64>,
    pub(super) message: String,
    pub(super) agent_id: Option<i64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    #[serde(default)]
    pub(super) extra_steps: usize,
    pub(super) rework: Option<crate::store::Rework>,
}

enum Submission {
    Background,
    Wait(Reply),
    Resume(i64, Resume),
}

impl RunService {
    pub fn enqueue(self: &Arc<Self>, id: i64, input: ChatInput) -> RunResult<Receipt> {
        self.submit(id, input, Submission::Background)
    }

    /// 调用方提前断开时，已受理的回合仍由队列执行完。
    pub async fn chat(self: &Arc<Self>, id: i64, input: ChatInput) -> RunResult<Value> {
        let (tx, rx) = oneshot::channel();
        let receipt = self.submit(id, input, Submission::Wait(tx))?;
        if receipt.duplicate {
            return Ok(json!(receipt));
        }
        rx.await
            .map_err(|_| RunError::Internal("会话任务中断".into()))?
    }

    pub fn resume(self: &Arc<Self>, chat: i64, run: i64, body: Resume) -> RunResult<Receipt> {
        if body.extra_steps > 256 {
            return Err(RunError::invalid("每次最多追加 256 步"));
        }
        let payload = tokio::task::block_in_place(|| self.store.resume_payload(chat, run))?
            .ok_or_else(|| {
                RunError::conflict("任务不可恢复，历史已变化或存在结果未知的操作，请先核对记录")
            })?;
        let input = serde_json::from_value(payload)
            .map_err(|_| RunError::conflict("缺少可恢复的原始请求"))?;
        self.submit(chat, input, Submission::Resume(run, body))
    }

    fn submit(self: &Arc<Self>, id: i64, input: ChatInput, mode: Submission) -> RunResult<Receipt> {
        let receipt = self.with_queues(|queues| self.admit(queues, id, input, mode))?;
        self.dispatch();
        Ok(receipt)
    }

    fn duplicate(&self, id: i64, key: &str, request: &Value) -> RunResult<Option<Receipt>> {
        validate_key(key)?;
        if let Some((run_id, old)) = self.store.admission(id, key)? {
            if &old != request {
                return Err(RunError::conflict("请求 ID 已用于其他内容"));
            }
            return Ok(Some(Receipt {
                run_id,
                duplicate: true,
            }));
        }
        Ok(None)
    }

    fn admit(
        &self,
        queues: &mut TurnQueues,
        id: i64,
        input: ChatInput,
        mode: Submission,
    ) -> RunResult<Receipt> {
        let request = json!(&input);
        let message = input.message.trim();
        if message.is_empty() {
            return Err(RunError::invalid("请输入消息"));
        }

        if !matches!(mode, Submission::Resume(..))
            && let Some(key) = input.request_id.as_deref()
            && let Some(receipt) = self.duplicate(id, key, &request)?
        {
            return Ok(receipt);
        }
        let info = self.store.info(id)?;
        if info.parent_conversation_id.is_some() {
            return Err(RunError::conflict("子任务会话仅供查看"));
        }
        let agent_id = match input.agent_id {
            Some(id) => self.store.agent(id).map_err(RunError::agent)?.id,
            None => info.default_agent_id,
        };
        if let Some(inference) = &input.inference {
            let (models, _) = self.model.choices();
            if !models.iter().any(|m| m.id == inference.model)
                || (!inference.effort.is_empty()
                    && !ModelRef::parse(&inference.model)
                        .efforts()
                        .contains(&inference.effort.as_str()))
            {
                return Err(RunError::invalid("本轮模型或思考档位不可用，请重新选择"));
            }
        }
        let workflow = if input.workflow {
            let agent = self.store.agent(agent_id).map_err(RunError::agent)?;
            let plan = agent.settings.preferences.plan();
            if plan.is_none()
                || !self
                    .store
                    .effective_tools(agent_id, info.project_id)?
                    .delegate_task
            {
                return Err(RunError::invalid("请为接收助手配置协作流程并开启委派权限"));
            }
            plan
        } else {
            None
        };

        let approvals =
            (self.managed() && !matches!(mode, Submission::Wait(_))).then(Default::default);
        let workspace_id = self.resolve_workspace(info.project_id, input.workspace_id, false)?;
        if queues.full() {
            return Err(RunError::Full);
        }
        let (run_id, reply, steering) = match mode {
            Submission::Resume(run, options) => {
                let steering = self.store.steering(run)?;
                if queues.contains(id)
                    || !self
                        .store
                        .requeue(id, run, options.extra_steps, options.rework.as_ref())?
                {
                    return Err(RunError::conflict("请等待当前会话空闲并检查任务状态"));
                }
                (run, None, steering)
            }
            mode => {
                let run = self
                    .store
                    .create_run(id, agent_id, workspace_id, message, &request)?;
                let reply = if let Submission::Wait(reply) = mode {
                    Some(reply)
                } else {
                    None
                };
                (run, reply, Vec::new())
            }
        };
        let work = TurnWork {
            run_id,
            workspace_id,
            workflow,
            inference: input.inference,
            agent_id,
            message: message.to_owned(),
            cancel: Default::default(),
            partial: Default::default(),
            steering: crate::conversation::Steering::new(steering),
            approvals,
        };
        queues.push(id, info.project_id.unwrap_or_default(), work, reply);
        Ok(Receipt {
            run_id,
            duplicate: false,
        })
    }

    /// 目录归属来自会话的项目。多目录时聊天可不挂载目录，计划任务需要明确选择。
    pub(super) fn resolve_workspace(
        &self,
        project: Option<i64>,
        selected: Option<i64>,
        scheduled: bool,
    ) -> RunResult<Option<i64>> {
        let spaces = match project {
            Some(project) => self.store.project_workspaces(project)?,
            None if selected.is_some() && scheduled => {
                return Err(RunError::invalid("请先选择项目"));
            }
            None => Vec::new(),
        };
        match selected {
            Some(id) if spaces.iter().any(|space| space.id == id) => Ok(Some(id)),
            None if spaces.len() == 1 => Ok(Some(spaces[0].id)),
            _ if scheduled && !spaces.is_empty() => Err(RunError::invalid("请选择任务工作目录")),
            Some(_) => Err(RunError::invalid("工作空间不属于当前项目")),
            None => Ok(None),
        }
    }
}
