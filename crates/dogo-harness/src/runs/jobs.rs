//! 计划任务只负责确定触发时机。工作目录、权限、排队与去重走普通会话入口。
use super::{ChatInput, RunError, RunResult, RunService};
use crate::workspace;
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct JobSpec {
    chat: i64,
    message: String,
    agent_id: i64,
    workspace_id: Option<i64>,
    #[serde(default)]
    workflow: bool,
    #[serde(default)]
    start: i64,
    #[serde(default)]
    repeat: i64,
    #[serde(default)]
    watch: String,
}

impl JobSpec {
    fn signature(&self, state: &RunService) -> Result<Option<String>, RunError> {
        if self.watch.is_empty() {
            return Ok(None);
        }
        let bad = |e: &str| RunError::invalid(e);
        let pid = state
            .store
            .info(self.chat)?
            .project_id
            .ok_or_else(|| bad("文件事件需要项目"))?;
        if !state
            .store
            .effective_tools(self.agent_id, Some(pid))?
            .read_file
        {
            return Err(bad("助手没有项目读取权限"));
        }
        let space = state
            .store
            .project_workspaces(pid)?
            .into_iter()
            .find(|s| Some(s.id) == self.workspace_id)
            .ok_or_else(|| bad("请选择所属目录"))?;
        let body = workspace::read(&space.root, &self.watch)
            .map_err(|_| bad("请选择目录内可读取的普通文本文件"))?;
        Ok(Some(format!("{:?}", digest(&SHA256, body.as_bytes()))))
    }
}
#[derive(Deserialize)]
pub struct Allocation {
    project: i64,
    slots: usize,
    priority: u8,
}

impl RunService {
    pub fn slots(&self) -> usize {
        self.with_queues(|q| q.slots)
    }

    pub fn allocate(self: &Arc<Self>, input: Allocation) -> RunResult<()> {
        self.store.project(input.project)?;
        self.with_queues(|q| {
            if input.slots == 0 || input.slots > q.slots || input.priority > 5 {
                return Err(RunError::invalid("请检查项目槽位及优先级"));
            }
            self.store
                .allocate(input.project, input.slots, input.priority)?;
            q.rules.insert(input.project, (input.slots, input.priority));
            Ok::<_, RunError>(())
        })?;
        self.dispatch();

        Ok(())
    }

    pub fn schedule(&self, mut spec: JobSpec) -> RunResult<i64> {
        tokio::task::block_in_place(|| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let chat = self.store.info(spec.chat)?;
            self.store.agent(spec.agent_id).map_err(RunError::agent)?;
            if chat.parent_conversation_id.is_some()
                || spec.message.trim().is_empty()
                || spec.message.len() > 24000
                || (spec.repeat != 0 && !(60..=31536000).contains(&spec.repeat))
                || spec.start > now + 315360000
                || (!spec.watch.is_empty() && spec.repeat != 0)
            {
                return Err(RunError::invalid(
                    "仅主会话可创建任务，重复至少间隔一分钟，文件触发与定时重复互斥",
                ));
            }

            spec.workspace_id = self.resolve_workspace(chat.project_id, spec.workspace_id, true)?;
            let signature = spec.signature(self)?;
            Ok(self
                .store
                .schedule(spec.chat, json!(spec), spec.start.max(now), signature)?)
        })
    }

    pub async fn unschedule(&self, id: i64) -> RunResult<()> {
        let _guard = self.job_lock.lock().await;
        if !self.store.unschedule(id)? {
            return Err(RunError::Missing("计划不存在".into()));
        }
        Ok(())
    }

    pub async fn scheduler(self: Arc<Self>, shutdown: CancellationToken) {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(750)) => {
                    let _guard = self.job_lock.lock().await;
                    if let Err(e) = tokio::task::block_in_place(|| self.tick()) {
                        eprintln!("调度任务失败 {e}");
                    }
                }
            }
        }
    }

    fn tick(self: &Arc<Self>) -> rusqlite::Result<()> {
        for job in self.store.due_jobs()? {
            let Ok(spec) = serde_json::from_value::<JobSpec>(job.spec.clone()) else {
                self.store
                    .advance(&job, 0, None, None, Some("无法读取任务配置"))?;
                continue;
            };
            let signature = match spec.signature(self) {
                Err(error) => {
                    self.store
                        .advance(&job, 30, None, None, Some(&error.to_string()))?;
                    continue;
                }
                Ok(v) => v,
            };
            if signature.is_some() && signature == job.signature {
                self.store.advance(&job, 2, None, None, None)?;
                continue;
            }
            let input = ChatInput {
                request_id: Some(format!("schedule-{}-{}", job.id, job.generation)),
                message: spec.message,
                agent_id: Some(spec.agent_id),
                workspace_id: spec.workspace_id,
                workflow: spec.workflow,
                inference: None,
            };
            match self.enqueue(job.chat, input) {
                Ok(receipt) => self.store.advance(
                    &job,
                    if signature.is_some() { 2 } else { spec.repeat },
                    signature.as_deref(),
                    Some(receipt.run_id),
                    None,
                )?,
                Err(error) => self.store.advance(
                    &job,
                    if matches!(error, RunError::Full) {
                        5
                    } else {
                        0
                    },
                    None,
                    None,
                    Some(&error.to_string()),
                )?,
            }
        }
        Ok(())
    }
}
