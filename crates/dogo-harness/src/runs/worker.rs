//! 出队后重新取得助手设置和最新历史，在队列锁外执行。结束时在锁内完成写回与回复，
//! 同一会话的下一轮只能看到已提交的历史，取消也不能越过这条边界。
use super::{
    RunError, RunResult, RunService, history,
    queue::{TurnQueues, TurnWork},
};
use crate::{
    agent::Agent,
    agent_loop::{Publication, TurnRunner},
    conversation::{Conversation, ConversationInfo},
    store::{SaveCheckpoint, SqliteStore},
};
use std::{sync::Arc, time::Duration};

struct Prepared {
    agent: Agent,
    conversation: Conversation,
    checkpoint: SaveCheckpoint,
    bonus: usize,
    used: usize,
}

struct Completed {
    conversation: Conversation,
    publication: Option<Publication>,
    checkpoint: SaveCheckpoint,
}

impl RunService {
    pub(super) async fn run_queue(self: Arc<Self>, id: i64, work: Arc<TurnWork>) {
        let result = self.execute(id, &work).await;
        self.with_queues(|q| self.finish(q, id, result));
        if let Some(notify) = self.on_finish {
            notify(id);
        }
        self.dispatch();
    }

    fn load_turn(&self, id: i64, work: &TurnWork) -> RunResult<Prepared> {
        let store = &self.store;
        self.set_run_status(work.run_id, "running", None)?;
        let (bonus, used) = store.budget(work.run_id)?;
        let mut agent = store.agent(work.agent_id).map_err(RunError::agent)?;
        if let Some(inference) = &work.inference {
            agent.settings.model = inference.model.clone();
            agent.settings.preferences.effort = inference.effort.clone();
            agent.settings.preferences.quick = inference.quick;
        }
        let scope = self
            .model
            .history_scope(&agent.settings.model, work.workspace_id);
        let (mut conversation, checkpoint) = Conversation::load(
            store,
            id,
            work.run_id,
            work.agent_id,
            scope.clone(),
            agent.settings.preferences.history_mode,
        )?;
        if let Some(project) = conversation.project.as_mut() {
            project.workspace_root = match work.workspace_id {
                Some(id) => Some(
                    store
                        .project_workspaces(project.id)?
                        .into_iter()
                        .find(|w| w.id == id)
                        .ok_or_else(|| RunError::conflict("工作空间已解除关联"))?
                        .root,
                ),
                None => None,
            };
        }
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

        Ok(Prepared {
            agent,
            conversation,
            checkpoint,
            bonus,
            used,
        })
    }

    async fn execute(&self, id: i64, work: &TurnWork) -> RunResult<Completed> {
        if work.cancel.is_cancelled() {
            return Err(RunError::cancelled());
        }
        let Prepared {
            agent,
            conversation,
            checkpoint,
            bonus,
            used,
        } = tokio::task::block_in_place(|| self.load_turn(id, work))?;
        let runner = TurnRunner {
            run_id: work.run_id,
            workspace_id: work.workspace_id,
            workflow: work.workflow.as_ref(),
            cancel: work.cancel.clone(),
            remaining_steps: self
                .limits
                .max_steps
                .saturating_add(bonus)
                .saturating_sub(used)
                .into(),
            bonus,
            used,
            client: &self.model,
            resources: &self.tools,
            store: &self.store,
            partial: &work.partial,
            steering: &work.steering,
            approvals: work.approvals.clone(),
        };

        let timeout = match agent.settings.preferences.timeout_seconds {
            0 => self.limits.timeout,
            seconds => self.limits.timeout.min(Duration::from_secs(seconds as u64)),
        };
        let turn = runner.run_conversation(&agent, conversation, &work.message);
        let (conversation, publication) = tokio::select! {
            biased;
            _=work.cancel.cancelled()=>return Err(RunError::cancelled()),
            result=tokio::time::timeout(timeout,turn)=>result
                .map_err(|_|RunError::Execution("任务执行超过时间上限".into()))?
                .map_err(RunError::execution)?,
        };
        Ok(Completed {
            conversation,
            publication,
            checkpoint,
        })
    }

    fn finish(&self, queues: &mut TurnQueues, id: i64, result: RunResult<Completed>) {
        let turn = queues.take_head(id);
        let work = &turn.work;
        if work.cancel.is_cancelled() {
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
            if let Some(reply) = turn.reply {
                let _ = reply.send(Err(RunError::cancelled()));
            }
            return;
        }
        let saved = result.and_then(|done| done.save(&self.store, work));
        if let Err(error) = &saved {
            let status = if self.store.paused(work.run_id).unwrap_or(false) {
                "paused"
            } else {
                "failed"
            };
            let reason = error.to_string();
            if let Err(e) = self.set_run_status(work.run_id, status, Some(&reason)) {
                eprintln!("保存失败状态时出错 {e}");
            }
            queues.fail(id, work, &reason);
        }
        if let Some(reply) = turn.reply {
            let result = saved.and_then(|info| {
                history::snapshot(&self.store, &info, queues.progress(id), self.managed())
            });
            let _ = reply.send(result);
        }
    }
}

impl Completed {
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
