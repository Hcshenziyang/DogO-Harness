//! 第 1 站：接收一条消息。想跟着普通聊天走一遍，先看 chat → submit → admit。
//! 这里的 id 是会话 ID。一个会话能发很多条消息，每次新建任务都会得到自己的 run_id。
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

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
/// 受理请求时的模型选择和思考档位。空字符串表示默认档位。
pub(super) struct Inference {
    pub(super) model: String, // 模型
    #[serde(default)]
    pub(super) effort: String, // 思考档位，空字符串表示默认档位
    #[serde(default)]
    pub(super) quick: bool, // 快速模式
}

/// 受理回执。拿到 run_id 就可以查进度，此时任务可能还在排队。
#[derive(serde::Serialize)]
pub struct Receipt {
    pub(super) run_id: i64,
    pub(super) duplicate: bool,
}

/// 提交时保存这份输入。恢复任务时可以据此找回原消息和当时的选项。
#[derive(Deserialize, serde::Serialize)]
pub struct ChatInput {
    /// 客户端重发同一次请求时应沿用这个 ID，便于识别重复提交。
    pub(super) request_id: Option<String>,
    pub(super) inference: Option<Inference>,
    #[serde(default)]
    pub(super) workflow: bool,
    pub(super) workspace_id: Option<i64>,
    pub(super) message: String,
    pub(super) agent_id: Option<i64>,
}
/// 恢复任务时可指定需要返工的内容。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub(super) rework: Option<crate::store::Rework>,
}

/// 三种入口最终都走 submit。只有 Wait 需要把执行结果发回正在等待的调用方。
enum Submission {
    Background,          // 直接入队，后台执行。调用方不等结果。
    Wait(Reply),         // 入队后等待结果。调用方会阻塞直到任务完成或失败。
    Resume(i64, Resume), // 恢复指定的 run_id，可附带返工目标。
}

impl RunService {
    // ************************************************************************
    // 二、选择入口。普通聊天从 chat 开始读
    // ************************************************************************
    /// 后台提交。受理后直接返回回执，调用方可以稍后查询结果。当前常规聊天都走这个路径。
    pub fn enqueue(self: &Arc<Self>, id: i64, input: ChatInput) -> RunResult<Receipt> {
        self.submit(id, input, Submission::Background)
    }

    /// 等这一轮执行结束再回复。即使调用方中途断开，已受理的任务也会继续执行。当前主要测试使用。
    pub async fn chat(self: &Arc<Self>, id: i64, input: ChatInput) -> RunResult<Value> {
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
        let payload = tokio::task::block_in_place(|| self.store.resume_payload(chat, run))?
            .ok_or_else(|| {
                RunError::conflict("任务不可恢复，历史已变化或存在结果未知的操作，请先核对记录")
            })?;
        let input = serde_json::from_value(payload)
            .map_err(|_| RunError::conflict("缺少可恢复的原始请求"))?;
        self.submit(chat, input, Submission::Resume(run, body))
    }

    // ************************************************************************
    // 三、先把任务放进队列，再尝试启动它
    // ************************************************************************
    /// 在队列锁内检查并登记请求。离开 with_queues 后，才调用 mod.rs 的 dispatch。
    fn submit(self: &Arc<Self>, id: i64, input: ChatInput, mode: Submission) -> RunResult<Receipt> {
        let receipt = self.with_queues(|queues| self.admit(queues, id, input, mode))?;
        self.dispatch();
        Ok(receipt) // 受理成功后回执
    }

    /// 同一会话里，请求 ID 和内容都相同就返回旧回执。同一个 ID 换了内容则报错。幂等。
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

    // ************************************************************************
    // 四、admit 具体做了哪些检查？
    // ************************************************************************
    /// 检查、创建运行记录和入队期间一直持有队列锁，避免两次提交同时通过重复检查。
    fn admit(
        &self,
        queues: &mut TurnQueues,
        id: i64,
        input: ChatInput,
        mode: Submission,
    ) -> RunResult<Receipt> {
        // 第 1 步：保留整份请求供比对和恢复，实际执行时用去掉首尾空白的消息。
        let request = json!(&input);
        let message = input.message.trim();
        if message.is_empty() {
            return Err(RunError::invalid("请输入消息"));
        }

        // 恢复任务本来就要复用旧记录，所以跳过普通提交的去重检查。
        if !matches!(mode, Submission::Resume(..))
            && let Some(key) = input.request_id.as_deref()
            && let Some(receipt) = self.duplicate(id, key, &request)?
        {
            return Ok(receipt);
        }
        // 第 2 步：确定这个会话由谁回答。没有点名助手时，用会话的默认助手。
        let info = self.store.info(id)?;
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
                    && !ModelRef::parse(&inference.model)
                        .efforts()
                        .contains(&inference.effort.as_str()))
            {
                return Err(RunError::invalid("本轮模型或思考档位不可用，请重新选择"));
            }
        }
        // 第 3 步：只有明确要求协作时，才在这里检查流程配置和委派权限。
        let workflow = if input.workflow {
            let agent = self.store.agent(agent_id).map_err(RunError::agent)?;
            let plan = agent.settings.preferences.plan();
            if plan.is_none() || !self.store.tool_policy(agent_id)?.delegate_task {
                return Err(RunError::invalid("请为接收助手配置协作流程并开启委派权限"));
            }
            plan
        } else {
            None
        };

        // 第 4 步：准备审批和工作目录。受管模式下，后台提交和恢复任务才创建审批通道。
        let approvals =
            (self.managed() && !matches!(mode, Submission::Wait(_))).then(Default::default);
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
        // 第 6 步：把执行需要的数据装进 TurnWork。助手的详细设置等轮到它时再读。
        let work = TurnWork {
            run_id,
            workspace_id,
            workflow,
            inference: input.inference,
            agent_id,
            message: message.to_owned(),
            cancel: Default::default(),
            partial: Default::default(),
            commentary: Default::default(),
            steering: crate::conversation::Steering::new(steering),
            approvals,
        };
        // 下一站是 queue.rs 的 push。这里只排队，返回 submit 后才触发调度。
        queues.push(id, info.project_id.unwrap_or_default(), work, reply);
        Ok(Receipt {
            run_id,
            duplicate: false,
        })
    }

    // ************************************************************************
    // 五、这次对话能用哪个工作目录？
    // ************************************************************************
    /// 默认目录只属于独立会话。恢复和计划任务保存的 ID 也必须仍在可用范围内。
    pub(super) fn resolve_workspace(
        &self,
        project: Option<i64>,
        selected: Option<i64>,
        scheduled: bool,
    ) -> RunResult<Option<i64>> {
        let spaces = self.store.available_workspaces(project)?;
        match selected {
            Some(id) if spaces.iter().any(|space| space.id == id) => Ok(Some(id)),
            None if spaces.len() == 1 => Ok(Some(spaces[0].id)),
            _ if scheduled && !spaces.is_empty() => Err(RunError::invalid("请选择任务工作目录")),
            Some(_) => Err(RunError::invalid("工作目录已变更或不属于当前会话")),
            None => Ok(None),
        }
    }
}
