mod step;
mod workflow;

use crate::{
    agent::{Agent, Preferences, Workflow},
    conversation::{Conversation, MessageHistory},
    llm::ModelClient,
    project::Project,
    store::SqliteStore,
    tools,
};
use serde_json::json;
use std::error::Error;
use step::StepOutcome;
use tokio::task::block_in_place;

// ******************************** 单次用户回合 ********************************

/// 一轮执行中保持固定的模型、指令和工作目录。工具授权在每次模型请求前取快照。
struct TurnContext<'a> {
    agent_id: i64,
    model: &'a str,
    preferences: &'a Preferences,
    handoff: String,
    offset: usize,
    node: Option<usize>,
    owner: Option<i64>,
    ancestors: Vec<i64>,
    max_depth: usize,
    staged: bool,
    review: bool,
    pending: Option<Pending>,

    instructions: String,
    tools: tools::TurnTools,
    project: Option<&'a Project>,
    /// 普通回合可作为委派来源；子任务在完成之前只存在于内存中。
    conversation_id: Option<i64>,
}

/// 普通回合和委派回合共用同一套模型并发额度与工具连接。
pub(crate) struct TurnRunner<'a> {
    pub(crate) run_id: i64,
    pub(crate) bonus: usize,
    pub(crate) used: usize,
    pub(crate) workflow: Option<&'a Workflow>,
    pub(crate) workspace_id: Option<i64>,
    pub(crate) cancel: std::sync::Arc<tools::RunCancellation>,
    pub(crate) remaining_steps: std::sync::atomic::AtomicUsize,
    pub(crate) client: &'a ModelClient,
    pub(crate) partial: &'a std::sync::Mutex<String>,
    pub(crate) commands: Option<std::sync::Arc<tools::CommandGate>>,
    pub(crate) registry: &'a tools::AgentToolRegistry,
    pub(crate) store: &'a SqliteStore,
}

impl TurnRunner<'_> {
    fn meter(
        &self,
        step: i64,
        agent: i64,
        reply: &crate::llm::Completion,
        bytes: usize,
    ) -> Result<(), Box<dyn Error>> {
        let provider = reply
            .model
            .strip_prefix("gateway/")
            .and_then(|r| r.split_once('/'))
            .map(|p| p.0)
            .unwrap_or_default();
        let catalog = self.client.catalog.read().unwrap();
        let prices = catalog.managed.get(provider);
        let data = reply.meter(bytes, prices);
        self.store.add_usage(step, provider, &reply.model, &data)?;
        let (used, total) = self.store.quota(self.run_id, agent, provider)?;
        let limit = self.store.agent(agent)?.settings.preferences.token_limit;
        if limit > 0 && used > limit as u64
            || prices.is_some_and(|p| p.monthly_tokens > 0 && total > p.monthly_tokens)
        {
            return Err("已超过 Token 预算，本次模型返回的工具未执行".into());
        }
        Ok(())
    }

    fn check_budget(&self, context: &TurnContext<'_>) -> Result<(), Box<dyn Error>> {
        let provider = context
            .model
            .strip_prefix("gateway/")
            .and_then(|r| r.split_once('/'))
            .map(|p| p.0)
            .unwrap_or_default();
        let (used, total) = self.store.quota(self.run_id, context.agent_id, provider)?;
        let limit = context.preferences.token_limit;
        if limit > 0 && used >= limit as u64 {
            return Err("已达到助手 Token 预算".into());
        }
        if self
            .client
            .catalog
            .read()
            .unwrap()
            .managed
            .get(provider)
            .is_some_and(|p| p.monthly_tokens > 0 && total >= p.monthly_tokens)
        {
            return Err("已达到供应商本月 Token 预算".into());
        }
        Ok(())
    }

    fn prepare<'a>(
        &self,
        agent: &'a Agent,
        project: Option<&'a Project>,
        conversation_id: Option<i64>,
    ) -> Result<TurnContext<'a>, Box<dyn Error>> {
        let workspace_root = project.and_then(|project| project.workspace_root.clone());
        let mut tools = self.registry.turn(
            agent.id,
            &agent.settings.memory,
            workspace_root,
            conversation_id.and(self.commands.clone()),
            self.cancel.clone(),
        )?;
        tools.track(self.run_id);
        tools.project = project.map(|p| p.id);
        tools.workspace = project.map(|p| p.id).zip(self.workspace_id);
        tools.preferences = agent.settings.preferences.clone();
        let instructions = agent.settings.model_instructions();
        Ok(TurnContext {
            agent_id: agent.id,
            model: &agent.settings.model,
            instructions,
            preferences: &agent.settings.preferences,
            handoff: String::new(),
            offset: 0,
            node: None,
            owner: conversation_id,
            ancestors: vec![],
            max_depth: agent.settings.preferences.max_depth.max(1),
            staged: false,
            review: false,
            pending: None,
            tools,
            project,
            conversation_id,
        })
    }

    pub(crate) async fn run_conversation(
        &self,
        agent: &Agent,
        mut conversation: Conversation,
        user_input: &str,
    ) -> Result<(Conversation, Option<Publication>), Box<dyn Error>> {
        let mut context = self.prepare(
            agent,
            conversation.project.as_ref(),
            Some(conversation.info.id),
        )?;
        let cap = context.preferences.step_limit;
        if cap > 0 {
            self.remaining_steps.fetch_min(
                cap.saturating_add(self.bonus).saturating_sub(self.used),
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        if let Some(workflow) = self.workflow {
            if context.preferences.plan().as_ref() != Some(workflow) {
                return Err("排队期间协作流程已变更，请核对后重新发送".into());
            }
            let dialogue = if context.preferences.share_dialogue {
                conversation
                    .history
                    .visible_excerpt(context.preferences.history_turns)
            } else {
                String::new()
            };
            self.run_workflow(&mut context, user_input, &dialogue, workflow)
                .await?;
        }
        self.run_turn(&mut context, &mut conversation.history, user_input)
            .await?;
        let publication = context.pending.take().map(|pending| Publication {
            pending,
            tools: context.tools,
        });
        Ok((conversation, publication))
    }

    /// 一个 Turn 接收一次输入，始终用同一个上下文推进 Step，直到模型给出最终答复。
    async fn run_turn(
        &self,
        context: &mut TurnContext<'_>,
        history: &mut MessageHistory,
        input: &str,
    ) -> Result<String, Box<dyn Error>> {
        context.offset = history.messages().len();
        let restored = if context.conversation_id.is_some() && !context.staged {
            self.store.restore_exchange(self.run_id)?
        } else {
            vec![]
        };
        if restored.is_empty() {
            history.add_user(input)
        } else {
            history.add_output(restored);
            context.instructions.push_str("\n此任务已从断点恢复，已返回结果的操作不得重复执行。未执行的操作如仍有需要应重新申请授权。");
        }
        let mut steps = 0;
        let mut failures = step::RepeatedFailure::default();
        loop {
            if self.store.paused(self.run_id)? {
                return Err("任务已在步骤边界暂停".into());
            }
            self.check_budget(context)?;
            steps += 1;
            if context.preferences.step_limit > 0
                && steps > context.preferences.step_limit + self.bonus
            {
                return Err("达到助手设置的模型步数上限".into());
            }
            self.remaining_steps
                .try_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |remaining| {
                        if context.conversation_id.is_none() && remaining <= 1 {
                            None
                        } else {
                            remaining.checked_sub(1)
                        }
                    },
                )
                .map_err(|_| "达到本次任务的模型步数上限")?;
            match self
                .run_step(context, history, input, &mut failures)
                .await?
            {
                StepOutcome::Continue => {
                    if context.conversation_id.is_some() && !context.staged {
                        self.store
                            .checkpoint(self.run_id, &history.messages()[context.offset..])?;
                    }
                    continue;
                }
                StepOutcome::Finished(answer) => return Ok(answer),
            }
        }
    }

    async fn delegate(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        request: &tools::ToolRequest<'_>,
    ) -> Result<String, String> {
        let task = snapshot.delegation(request.arguments)?;
        let child = self
            .run_child(
                parent,
                snapshot,
                request.call_id,
                task.agent_id,
                &task.task,
                false,
                ChildSpace::Shared,
            )
            .await?;
        Ok(
            json!({"conversation_id":child.id,"agent_id":task.agent_id,"result":child.answer})
                .to_string(),
        )
    }

    async fn run_child(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        call_id: &str,
        agent_id: i64,
        task: &str,
        read_only: bool,
        space: ChildSpace,
    ) -> Result<ChildResult, String> {
        let parent_id = parent.owner.ok_or("缺少主会话")?;
        if parent.ancestors.len() >= parent.max_depth
            || parent.ancestors.contains(&agent_id)
            || agent_id == parent.agent_id
        {
            return Err("超出委派层级或出现循环依赖".into());
        }
        if !snapshot.permits_agent(agent_id) {
            return Err("协作助手未授权或已取消授权".into());
        }
        let agent = block_in_place(|| self.store.agent(agent_id)).map_err(|e| e.to_string())?;
        let current =
            block_in_place(|| self.store.agent(parent.agent_id)).map_err(|e| e.to_string())?;
        if !current
            .settings
            .preferences
            .permits_target(agent_id, &agent.settings.model)
        {
            return Err("协作助手未授权或已取消授权".into());
        }
        let mut child = self
            .prepare(&agent, parent.project, None)
            .map_err(|e| e.to_string())?;
        if !self
            .store
            .effective_tools(parent.agent_id, parent.tools.project)
            .map_err(|e| e.to_string())?
            .delegate_task
        {
            return Err("委派授权已撤销".into());
        }
        child.owner = Some(parent_id);
        child.ancestors = parent.ancestors.clone();
        child.ancestors.push(parent.agent_id);
        child.max_depth = parent.max_depth.min(child.preferences.max_depth.max(1));
        child.tools.inherit(
            parent.agent_id,
            snapshot,
            read_only || parent.conversation_id.is_none(),
        );
        if parent.conversation_id.is_none() {
            child.tools.isolate(snapshot.source().map(str::to_owned));
            child
                .instructions
                .push_str("\n你是下一级只读顾问，无权修改文件、调用外部工具或发布结果。");
        }
        if let ChildSpace::Isolated(root, review, node, scope) = space {
            if let Some((space, source)) = scope {
                child.tools.workspace = child.tools.project.map(|pid| (pid, space));
                child.tools.workspace_root = Some(source);
            }
            child.node = (node > 0).then_some(node);
            child.review = review;
            child.staged = true;
            child.tools.isolate(root);
            child.tools.commands = self.commands.clone();
            child.instructions.push_str("\n若你的任务无法完成，或审查发现必须阻止写回的问题，调用 block_merge 并给出原因。按下面的步骤要求提交结论。");
            child.instructions.push_str(if read_only {
                "\n本步骤只读。核对你看到的快照，不要尝试写入。"
            } else {
                "\n你在独立工作副本内操作。仅修改分配给你的文件，返回改动与验证结果，主助手会合并。"
            });
        }
        let mut history = MessageHistory::default();
        // 直接等待子任务，取消父回合时这个 future 一起释放。
        let timeout = child.preferences.timeout_seconds;
        let done = Box::pin(self.run_turn(&mut child, &mut history, task));
        let result = if timeout == 0 {
            done.await
        } else {
            tokio::time::timeout(std::time::Duration::from_secs(timeout as u64), done)
                .await
                .map_err(|_| "子任务超出助手限时")?
        }
        .map_err(|e| e.to_string())?;
        let conversation_id = block_in_place(|| {
            self.store
                .save_child(parent_id, call_id, agent_id, task, history.messages())
        })
        .map_err(|e| e.to_string())?;
        Ok(ChildResult {
            id: conversation_id,
            answer: result,
            changes: child.tools.proposals()?,
        })
    }
}

enum ChildSpace {
    Shared,
    Isolated(Option<String>, bool, usize, Option<(i64, String)>),
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ChildResult {
    id: i64,
    answer: String,
    changes: Vec<tools::Proposal>,
}

struct Pending {
    batches: std::collections::BTreeMap<i64, tools::WorkspaceBatch>,
    writers: std::collections::BTreeSet<i64>,
}

pub(crate) struct Publication {
    pending: Pending,
    tools: tools::TurnTools,
}

impl Publication {
    pub(crate) fn commit<T>(
        &self,
        store: &SqliteStore,
        agent: i64,
        run: i64,
        cancel: &tools::RunCancellation,
        save: impl FnOnce(&[tools::Delta], bool) -> Result<T, String>,
    ) -> Result<T, String> {
        let batches = &self.pending.batches;
        let check = || {
            self.tools.allow_publish(&self.pending.writers)?;
            let project = self.tools.project.ok_or("缺少项目")?;
            let workspaces = store
                .project_workspaces(project)
                .map_err(|e| e.to_string())?;
            if batches
                .iter()
                .any(|(id, b)| !workspaces.iter().any(|w| w.id == *id && w.root == b.root()))
            {
                return Err("项目工作目录已变更，未发布".into());
            }
            Ok(())
        };
        let files = batches
            .iter()
            .flat_map(|(id, b)| b.changes().into_iter().map(move |d| (*id, b.root(), d)))
            .collect::<Vec<_>>();
        let changes = files
            .iter()
            .map(|(id, _, delta)| {
                let mut d = delta.clone();
                if self.tools.workspace.map(|w| w.1) != Some(*id) {
                    d.path = format!("/workspace/{id}/{}", d.path)
                }
                d
            })
            .collect::<Vec<_>>();
        let targets = files
            .iter()
            .map(|(_, root, d)| (*root, d))
            .collect::<Vec<_>>();
        if self.tools.preferences.preview_only {
            check()?;
            return save(&changes, true);
        }
        let step = store
            .begin_step(
                run,
                agent,
                "merge",
                "publish_files",
                None,
                self.tools.workspace_root.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        let result = tools::apply_workspaces(&targets, cancel, check, || save(&changes, false));
        let (status, note) = match &result {
            Ok(_) => (
                "completed",
                format!("已通过审查并写回 {} 个文件", changes.len()),
            ),
            Err(e) => ("failed", e.clone()),
        };
        if let Err(e) = store.update_step(step, status, Some(&note)) {
            eprintln!("无法更新合并记录 {e}");
        }
        result
    }
}
