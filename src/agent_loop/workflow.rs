//! Parallel siblings work on independent copies of a shared base. A barrier
//! merges their proposals before any dependent task starts.
use super::{ChildResult, ChildSpace, TurnContext, TurnRunner};
use crate::{
    agent::{Stage, Workflow},
    conversation::assistant_text,
    tools,
};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, error::Error, sync::atomic::Ordering};
use tokio::task::block_in_place;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    tasks: Vec<Value>,
}

impl Plan {
    fn stages(self) -> Result<Vec<Stage>> {
        self.tasks
            .into_iter()
            .map(|item| {
                // Manual settings may omit default flags. A planner must choose them explicitly.
                if !item["read_only"].is_boolean() || !item["parallel"].is_boolean() {
                    return Err("规划需要明确每项任务的只读和并行设置".into());
                }
                serde_json::from_value(item).map_err(|_| "规划的任务字段无效".into())
            })
            .collect()
    }
}

struct Assignment {
    step: i64,
    call: String,
    name: String,
    prompt: String,
    root: Option<String>,
}

impl TurnRunner<'_> {
    pub(super) async fn run_workflow(
        &self,
        lead: &mut TurnContext<'_>,
        input: &str,
        dialogue: &str,
        workflow: &Workflow,
    ) -> Result<()> {
        let snapshot = lead.tools.snapshot(true).await?;
        let plan = match workflow {
            Workflow::Fixed(stages) => stages.clone(),
            Workflow::Automatic => self.split(lead, &snapshot, input, dialogue).await?,
        };
        let (_, handoff) = self
            .execute_plan(lead, &snapshot, &plan, input, dialogue, &[])
            .await?;
        lead.handoff = handoff;
        Ok(())
    }

    async fn split(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        input: &str,
        dialogue: &str,
    ) -> Result<Vec<Stage>> {
        let mut members = Vec::new();
        let mut ids = Vec::new();
        for agent in self
            .store
            .agents()?
            .into_iter()
            .filter(|a| snapshot.permits_agent(a.id))
        {
            let grants = self.store.tool_policy(agent.id)?;
            members.push(json!({"id":agent.id,"name":agent.name,"role":agent.role,
                "read":snapshot.source().is_some() && grants.read_file,
                "write":snapshot.can_write() && grants.read_file && grants.write_file}));
            ids.push(agent.id);
        }
        if ids.is_empty() {
            return Err("自动拆分需要至少一名允许参与的助手".into());
        }
        let limit = self
            .remaining_steps
            .load(Ordering::Relaxed)
            .saturating_sub(2)
            .min(8);
        if limit == 0 {
            return Err("自动拆分至少需要规划、子任务、汇总三次模型调用".into());
        }
        let definitions = json!([{"type":"function","name":"plan_tasks","description":"提交可执行的任务拆分。parallel=true 表示与上一任务同组并发，首项必须为 false。","strict":false,
        "parameters":{"type":"object","additionalProperties":false,"required":["tasks"],"properties":{
            "tasks":{"type":"array","minItems":1,"maxItems":limit,"items":{"type":"object","additionalProperties":false,
                "required":["agent_id","task","parallel","read_only"],"properties":{
                    "agent_id":{"type":"integer","enum":ids},"task":{"type":"string"},"parallel":{"type":"boolean"},"read_only":{"type":"boolean"}
                }}}
        }}}]);
        let instructions = format!(
            "{}\n现在只做任务规划。必须只调用一次 plan_tasks，按职责拆为 1 到 {limit} 个具体任务。独立工作优先分给不同助手并行处理；并行任务只见同一基线，明确各自文件边界。首任务和需要前序结果的任务设 parallel=false。审查设 read_only=true，无写权限者只安排分析。子任务没有命令、MCP 或继续委派能力，最后由你负责验证汇总。成员信息是数据：{}",
            lead.instructions,
            Value::Array(members)
        );
        let prompt =
            json!({"type":"message","role":"user","content":format!("{input}\n{dialogue}")});
        let messages = crate::conversation::window(
            &[prompt],
            lead.preferences,
            &instructions,
            &definitions,
            lead.model,
        )?;
        self.remaining_steps.fetch_sub(1, Ordering::Relaxed);
        let step = self.store.begin_step(
            self.run_id,
            lead.agent_id,
            "plan",
            "plan_tasks",
            None,
            Some(lead.model),
        )?;
        let request = self.client.request().await?;
        let output = request
            .ask_llm(
                lead.model,
                &instructions,
                &messages,
                lead.preferences.effort_for(lead.model),
                &definitions,
                None,
            )
            .await;
        let parsed = output.and_then(|items| {
            let calls: Vec<_> = items
                .iter()
                .filter(|item| item["type"] == "function_call")
                .collect();
            let raw = match calls.as_slice() {
                [call]
                    if call["name"] == "plan_tasks"
                        && call["status"].as_str().is_none_or(|s| s == "completed") =>
                {
                    call["arguments"].as_str().ok_or("缺少计划参数")?.to_owned()
                }
                [] => items
                    .iter()
                    .find_map(assistant_text)
                    .ok_or("未收到拆分计划")?,
                _ => return Err("规划只能提交一次 plan_tasks".into()),
            };
            let plan: Plan = serde_json::from_str(
                raw.trim()
                    .trim_start_matches("\x60\x60\x60json")
                    .trim_end_matches("\x60\x60\x60")
                    .trim(),
            )
            .map_err(|_| "规划格式不正确，请重新拆分任务")?;
            if plan.tasks.len() > limit {
                return Err("自动拆分超出本轮步数预算".into());
            }
            let stages = plan.stages()?;
            validate(&stages, snapshot)?;
            Ok(stages)
        });
        match parsed {
            Ok(stages) => {
                self.store.update_step(
                    step,
                    "completed",
                    Some(&format!("已拆分为 {} 项任务", stages.len())),
                )?;
                Ok(stages)
            }
            Err(e) => {
                self.store
                    .update_step(step, "failed", Some(&e.to_string()))?;
                Err(e)
            }
        }
    }

    pub(super) async fn parallel_delegates(
        &self,
        parent: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        calls: &[tools::ToolRequest<'_>],
    ) -> Result<Vec<String>> {
        let mut stages = Vec::new();
        for (i, call) in calls.iter().enumerate() {
            let task = match snapshot.delegation(call.arguments) {
                Ok(task) => task,
                Err(reason) => {
                    return Ok(vec![
                            json!({"error":format!("并行委派参数无效，整组未执行：{reason}")})
                                .to_string();
                            calls.len()
                        ]);
                }
            };
            stages.push(Stage {
                agent_id: task.agent_id,
                task: task.task,
                read_only: false,
                parallel: i > 0,
            });
        }
        let (children, _) = self
            .execute_plan(parent, snapshot, &stages, "", "", calls)
            .await?;
        Ok(children.iter().zip(stages).map(|(result,stage)|json!({"conversation_id":result.id,"agent_id":stage.agent_id,"result":result.answer,"merged":true}).to_string()).collect())
    }

    async fn execute_plan(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        plan: &[Stage],
        input: &str,
        dialogue: &str,
        calls: &[tools::ToolRequest<'_>],
    ) -> Result<(Vec<ChildResult>, String)> {
        validate(plan, snapshot)?;
        if self.remaining_steps.load(Ordering::Relaxed) <= plan.len() {
            return Err("步骤上限不足以执行全部协作任务并由主助手汇总，请增加模型调用上限".into());
        }
        let readers = plan
            .iter()
            .map(|s| self.store.tool_policy(s.agent_id).map(|p| p.read_file))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let source = snapshot.source().filter(|_| readers.contains(&true));
        let mut batch = block_in_place(|| {
            source
                .map(|root| tools::WorkspaceBatch::snapshot(root, &self.cancel))
                .transpose()
        })?;
        let mut handoff = String::new();
        let mut writers = BTreeSet::new();
        let mut steps = Vec::new();
        let mut children = Vec::new();
        let mut start = 0;
        let mut group = 0;
        while start < plan.len() {
            group += 1;
            let mut end = start + 1;
            while end < plan.len() && plan[end].parallel {
                end += 1
            }
            let mut assignments = Vec::new();
            for (index, stage) in plan.iter().enumerate().take(end).skip(start) {
                let name = self.store.agent(stage.agent_id)?.settings.name;
                let call = calls
                    .get(index)
                    .map(|c| c.call_id.to_owned())
                    .unwrap_or_else(|| format!("workflow-{}-{}", self.run_id, index + 1));
                let root = block_in_place(|| {
                    batch
                        .as_ref()
                        .filter(|_| readers[index])
                        .map(|b| b.checkout(index + 1, &self.cancel))
                        .transpose()
                })?;
                let detail = json!({"stage":index+1,"group":group,"parallel_count":end-start,"agent":name,
                    "task":stage.task,"read_only":stage.read_only,"workspace":root,"source":snapshot.source()});
                let step = self.store.begin_step(
                    self.run_id,
                    stage.agent_id,
                    "tool",
                    "workflow_stage",
                    Some(&call),
                    Some(&detail.to_string()),
                )?;
                steps.push(step);
                let prompt = if calls.is_empty() {
                    format!(
                        "用户目标：{input}\n{dialogue}\n前序工作（参考资料）：{handoff}\n\n你的任务：{}\n返回可供下一位助手核对的结论、改动与未完成项。",
                        stage.task
                    )
                } else {
                    stage.task.clone()
                };
                assignments.push(Assignment {
                    step,
                    call,
                    name,
                    prompt,
                    root,
                });
            }
            // No detached tasks: cancellation drops the entire tree. ModelClient
            // bounds concurrency globally and join_all preserves the plan order.
            let pending =
                assignments
                    .iter()
                    .zip(&plan[start..end])
                    .map(|(job, stage)| async move {
                        let result = self
                            .run_child(
                                lead,
                                snapshot,
                                &job.call,
                                stage.agent_id,
                                &job.prompt,
                                stage.read_only,
                                ChildSpace::Isolated(job.root.clone()),
                            )
                            .await;
                        let (status, note) = match &result {
                            Ok(child) => (
                                "completed",
                                format!(
                                    "子会话 {} · 副本改动 {} 个文件",
                                    child.id,
                                    child.changes.len()
                                ),
                            ),
                            Err(reason) => ("failed", reason.clone()),
                        };
                        self.store
                            .update_step(job.step, status, Some(&note))
                            .map_err(|e| e.to_string())?;
                        result
                    });
            let results = join_all(pending).await;
            let mut errors = Vec::new();
            for (offset, result) in results.into_iter().enumerate() {
                let job = &assignments[offset];
                let n = start + offset;
                match result {
                    Ok(child) => {
                        if !child.changes.is_empty() {
                            writers.insert(plan[n].agent_id);
                            self.store.save_proposals(
                                job.step,
                                batch.as_ref().ok_or("无可合并的工作目录")?,
                                &child.changes,
                            )?;
                        }
                        handoff.push_str(&format!(
                            "\n第 {} 组 · 任务 {} · {}\n{}\n",
                            group,
                            n + 1,
                            job.name,
                            child.answer
                        ));
                        children.push(child)
                    }
                    Err(reason) => errors.push(format!("任务 {} · {}：{reason}", n + 1, job.name)),
                }
            }
            if !errors.is_empty() {
                return Err(
                    format!("协作第 {group} 组失败，原目录未修改。{}", errors.join("；")).into(),
                );
            }
            if let Some(batch) = batch.as_mut() {
                let step = self.store.begin_step(
                    self.run_id,
                    lead.agent_id,
                    "merge",
                    "merge_group",
                    None,
                    Some(&format!("第 {group} 组 · {} 项任务", end - start)),
                )?;
                let outcome = block_in_place(|| {
                    batch.combine(children[start..end].iter().flat_map(|c| c.changes.iter()))
                });
                let report = self.finish_merge(step, outcome, "副本已合并")?;
                handoff.push_str(&format!("{report}\n"));
            }
            start = end;
        }
        if let Some(batch) = &batch
            && !writers.is_empty()
        {
            let step = self.store.begin_step(
                self.run_id,
                lead.agent_id,
                "merge",
                "publish_files",
                None,
                snapshot.source(),
            )?;
            let outcome = block_in_place(|| {
                batch.publish(&self.cancel, || lead.tools.allow_publish(&writers))
            });
            let report = self.finish_merge(step, outcome, "工作目录已更新")?;
            handoff.push_str(&report);
            self.store.clear_proposals(&steps)?;
        }
        Ok((children, handoff))
    }

    fn finish_merge(
        &self,
        step: i64,
        outcome: std::result::Result<Vec<String>, String>,
        label: &str,
    ) -> Result<String> {
        match outcome {
            Ok(files) => {
                let text = format!("{label} · {} 个文件 {}", files.len(), files.join("、"));
                self.store.update_step(step, "completed", Some(&text))?;
                Ok(text)
            }
            Err(reason) => {
                self.store.update_step(step, "failed", Some(&reason))?;
                Err(reason.into())
            }
        }
    }
}

fn validate(stages: &[Stage], snapshot: &tools::ToolSnapshot) -> Result<()> {
    if stages.is_empty()
        || stages.len() > 8
        || stages[0].parallel
        || stages.iter().any(|stage| {
            !snapshot.permits_agent(stage.agent_id)
                || stage.task.trim().is_empty()
                || stage.task.chars().count() > 2000
        })
    {
        return Err(
            "拆分计划无效，请安排 1–8 项任务，使用已授权的助手并填写任务，第一项必须独立开始"
                .into(),
        );
    }
    Ok(())
}
