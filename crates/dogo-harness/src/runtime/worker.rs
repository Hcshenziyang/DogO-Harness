//! 第 4 站：执行一条已经拿到名额的消息。从 run_queue 开始，沿 execute 进入 runtime/turn。
//! 例如同一会话先问“单价多少”，再问“买三本呢”。第二条开始时才读历史，才能看到第一条的回答。
use super::{
    RunError, RunResult, RunService,
    queue::{TurnQueues, TurnWork},
};
use crate::{
    agent::Agent,
    events::{RunActor, RunFailure, RunStatus},
    runtime::turn::{Publication, TurnRunner},
    session::{Conversation, ConversationInfo},
    store::{SaveCheckpoint, SqliteStore},
};
use serde_json::Value;
use std::sync::Arc;

// ************************************************************************
// 一、执行前读出什么，执行后带回什么？
// ************************************************************************
/// 这里准备的是一整轮对话。dogo-agent 里的 Prepared 只用于一次模型请求。
struct Prepared {
    delegated: Option<super::delivery::Delegated>,
    notifications: Vec<Value>,
    agent: Agent,
    workspace: Option<crate::workspace::Workspace>,
    conversation: Conversation,
    checkpoint: SaveCheckpoint,
}

/// 循环成功后带回更新过的会话、可选的文件变更和保存时要核对的历史位置。
struct Completed {
    conversation: Conversation,
    publication: Option<Publication>,
    checkpoint: SaveCheckpoint,
}

impl RunService {
    // ************************************************************************
    // 二、后台任务的入口。一次 run_queue 只处理队首这一条消息
    // ************************************************************************
    /// mod.rs 的 dispatch 启动这里。id 指会话，work.run_id 指这次任务。
    pub(super) async fn run_queue(self: Arc<Self>, id: i64, work: Arc<TurnWork>) {
        // 取得执行名额即视为启动。加载失败仍会在收尾阶段产生明确终态。
        work.observation
            .mark_started(Some(RunActor::new(work.agent_id, false, None)));
        if let Err(error) = self.execute(id, &work).await {
            self.complete(id, &work, Err(error));
        }
    }

    /// 先保存本轮再放行下一轮。仅供查看的后台协助继续受退出和取消控制，不占会话队首。
    fn complete(self: &Arc<Self>, id: i64, work: &TurnWork, result: RunResult<Completed>) -> bool {
        let drain = self.with_queues(|q| {
            let success = self.finish(q, id, result);
            if success && work.assistance.close() {
                q.assisting.insert((id, work.run_id), work.cancel.clone());
                true
            } else {
                false
            }
        });
        if let Some(notify) = self.on_finish {
            notify(id);
        }
        // 第 3 步：空出了一个名额，重新检查所有会话的队首。
        self.dispatch();
        drain
    }

    // ************************************************************************
    // 三、轮到这条消息时，再读取助手设置和会话历史
    // ************************************************************************
    /// 加载本轮需要的数据，检查恢复任务时原来的执行条件是否还成立。
    fn load_turn(&self, id: i64, work: &TurnWork) -> RunResult<Prepared> {
        let store = &self.store;
        self.set_run_status(work.run_id, "running", None)?;
        let mut agent = store.agent(work.agent_id).map_err(RunError::agent)?;
        // 临时选项只覆盖本轮加载的助手配置，不写回助手的默认设置。
        if let Some(inference) = &work.inference {
            agent.settings.model = inference.model.clone();
            agent.settings.preferences.effort = inference.effort.clone();
        }
        let _ = work.running_model.set(agent.settings.model.clone());
        if !work.images.is_empty() && self.image_mode(&agent.settings.model).is_none() {
            return Err(RunError::invalid(
                "当前助手的模型已变更，无法读取图片，请重新选择",
            ));
        }
        // 用本轮实际选择的模型和工作目录确定历史范围，再读取已保存的对话。
        let scope = self
            .model
            .history_scope(&agent.settings.model, work.workspace_id);
        let (conversation, checkpoint) = Conversation::load(
            store,
            id,
            work.run_id,
            work.agent_id,
            scope.clone(),
            agent.settings.preferences.history_mode,
            work.share_images_with.as_deref() == Some(&agent.settings.model),
        )?;
        // 排队期间目录可能已被移除。按入队时选中的 ID 重新查找，找不到就停止。
        let workspace = match work.workspace_id {
            Some(id) => Some(
                store
                    .available_workspaces(conversation.project.as_ref().map(|p| p.id))?
                    .into_iter()
                    .find(|w| w.id == id)
                    .ok_or_else(|| RunError::conflict("工作空间已解除关联"))?,
            ),
            None => None,
        };
        // 用当前历史位置、模型范围和协作流程建立或核对恢复记录，避免接到错误的历史上。
        if !store.open_checkpoint(
            work.run_id,
            &scope,
            checkpoint.context_position,
            &work.workflow,
        )? {
            return Err(RunError::conflict(
                "会话、执行模型、工作目录或协作流程已改变，无法安全恢复",
            ));
        }

        let delegated = self.delivery_guard(
            work.run_id,
            id,
            work.agent_id,
            work.workspace_id,
            work.permission_mode.as_ref(),
        )?;
        let notifications =
            if delegated.is_none() && conversation.info.parent_conversation_id.is_none() {
                store.bind_notifications(id, work.agent_id, work.run_id)?
            } else {
                vec![]
            };
        Ok(Prepared {
            delegated,
            notifications,
            agent,
            workspace,
            conversation,
            checkpoint,
        })
    }

    // ************************************************************************
    // 四、启动这一轮对话，同时监听取消
    // ************************************************************************
    /// 这里的 execute 执行整轮对话。循环中的 Runtime::execute 只负责一批工具调用。
    async fn execute(self: &Arc<Self>, id: i64, work: &TurnWork) -> RunResult<()> {
        if work.cancel.is_cancelled() {
            return Err(RunError::cancelled());
        }
        let Prepared {
            delegated,
            notifications,
            agent,
            workspace,
            conversation,
            checkpoint,
        } = tokio::task::block_in_place(|| self.load_turn(id, work))?;
        // 把模型、工具和取消信号交给 TurnRunner。
        let runner = TurnRunner {
            assistance: &work.assistance,
            task: self.task_spec(work.run_id)?,
            service: self,
            delegated,
            notifications,
            conversation_id: id,
            compression: self.compression,
            permission_mode: work.permission_mode.clone(),
            policy: self.workflow_policy,
            images: &work.images,
            run_id: work.run_id,
            workspace,
            workflow: work.workflow.as_ref(),
            cancel: work.cancel.clone(),
            client: &self.model,
            resources: &self.tools,
            store: &self.store,
            partial: &work.partial,
            commentary: &work.commentary,
            steering: &work.steering,
            approvals: work.approvals.clone(),
            observation: Arc::clone(&work.observation),
        };

        // 下一站是 runtime/turn/mod.rs 的 run_conversation。这里先得到 Future，下面的 select! 才驱动它执行。
        let helpers = runner.assist_members(&agent, conversation.info.project_id, &work.message);
        tokio::pin!(helpers);
        let turn = runner.run_conversation(&agent, conversation, &work.message, work.resume_flow);
        let (conversation, publication) = tokio::select! {
            // 如果同一次检查里取消和执行结果都已就绪，优先处理取消。
            biased;
            _=work.cancel.cancelled()=>return Err(RunError::cancelled()),
            result = turn => result.map_err(RunError::execution)?,
            result = &mut helpers => {
                result?;
                return Err(RunError::conflict("协助意外结束"));
            }
        };
        let drain = self.complete(
            id,
            work,
            Ok(Completed {
                conversation,
                publication,
                checkpoint,
            }),
        );
        if drain {
            let result = tokio::select! {
                biased;
                _ = work.cancel.cancelled() => Err(RunError::cancelled()),
                result = &mut helpers => result,
            };
            if let Err(error) = result
                && let Err(e) = self.store.stop_assistance(work.run_id, &error.to_string())
            {
                eprintln!("记录后台协助中断失败：{e}");
            }
            self.with_queues(|q| q.assisting.remove(&(id, work.run_id)));
            self.notify_changed(id, work.run_id);
        }
        Ok(())
    }

    // ************************************************************************
    // 五、回到 run_queue 收尾。这里仍持有队列锁
    // ************************************************************************
    /// 负责保存这一轮的最终状态。与 Runtime::finish 检查模型回答的职责不同。
    fn finish(&self, queues: &mut TurnQueues, id: i64, result: RunResult<Completed>) -> bool {
        let turn = queues.take_head(id);
        let work = &turn.work;
        let (status, result) = if work.cancel.is_cancelled() {
            // 可能在模型刚回答完、结果还没保存时收到取消。再确认一次，避免把取消当作成功。
            let stopped = self.store.stop_active_run(
                work.run_id,
                &self.read_only,
                &work.partial.lock().unwrap(),
                work.steering.applied(),
            );
            if let Err(error) = stopped {
                let reason = format!("已停止，保存会话片段失败：{error}");
                if let Err(e) = self.set_run_status(work.run_id, "cancelled", Some(&reason)) {
                    eprintln!("保存取消状态失败 {e}");
                }
                queues.fail(id, work, &reason);
            }
            (RunStatus::Cancelled, Err(RunError::cancelled()))
        } else {
            // 执行成功才保存会话。执行报错和保存报错都在下面处理。
            let saved = result.and_then(|done| done.save(&self.store, work));
            let status = match &saved {
                Ok(_) => RunStatus::Succeeded,
                Err(RunError::Paused) => RunStatus::Paused,
                Err(_) => RunStatus::Failed,
            };
            if let Err(error) = &saved {
                let reason = error.to_string();
                // 主动暂停保留断点，不触发客户端失败提示或自动回填原消息。
                let failure = (status == RunStatus::Failed).then_some(reason.as_str());
                let saved_status = match failure {
                    Some(reason) => self.store.fail_active_run(
                        work.run_id,
                        reason,
                        &self.read_only,
                        &work.partial.lock().unwrap(),
                    ),
                    None => self.set_run_status(work.run_id, "paused", None),
                };
                if let Err(e) = saved_status {
                    queues.fail(id, work, &format!("保存任务状态失败：{e}"));
                } else if let Some(error) = failure {
                    queues.fail(id, work, error);
                }
            }
            let result = if turn.reply.is_some() || work.observation.wants_completion() {
                saved.and_then(|info| {
                    crate::session::snapshot(
                        &self.store,
                        &info,
                        queues.progress(id),
                        self.managed(),
                    )
                })
            } else {
                saved.map(|_| Value::Null)
            };
            (status, result)
        };
        // 原有同步调用方和运行句柄共享同一份完成结果。
        if let Some(reply) = turn.reply {
            let _ = reply.send(result.clone());
        }
        work.observation
            .finish(status, result.map_err(RunFailure::from));
        status == RunStatus::Succeeded
    }
}

impl Completed {
    /// 普通对话直接保存消息。有待提交的文件变更时，由 publication.commit 协调变更和消息保存。
    fn save(self, store: &SqliteStore, work: &TurnWork) -> RunResult<ConversationInfo> {
        let save = |changes: &[crate::workspace::Delta], preview: bool| {
            store.save_turn(
                dogo_storage::conversation::TurnMessages {
                    conversation_id: self.conversation.info.id,
                    messages: self.conversation.history.messages(),
                },
                self.checkpoint,
                work.agent_id,
                work.run_id,
                changes,
                preview,
            )
        };
        match self.publication {
            None => Ok(save(&[], false)?),
            Some(publication) => publication
                .commit(
                    store,
                    work.agent_id,
                    work.run_id,
                    &work.cancel,
                    |changes, preview| save(changes, preview).map_err(|e| e.to_string()),
                )
                .map_err(RunError::conflict),
        }
    }
}
