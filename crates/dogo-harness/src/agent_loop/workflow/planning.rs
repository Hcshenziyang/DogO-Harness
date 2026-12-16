//! 规划和准入。一次性验证所有成员的能力与依赖，避免执行一部分后才发现计划不成立。
use super::{Result, Stage, TurnContext, TurnRunner, team, tools};
use crate::agent::Policy;
use crate::conversation::assistant_text;
use crate::model::ModelRef;
use crate::steps::StepLog;
use dogo_ai::{Model, ModelInput};
use serde_json::json;
use std::{collections::BTreeSet, sync::atomic::Ordering};

impl TurnRunner<'_> {
    pub(super) async fn split(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        input: &str,
        dialogue: &str,
    ) -> Result<Vec<Stage>> {
        if snapshot.delegate_targets.is_empty() && !snapshot.allow_temporary {
            return Err("需要授权固定助手或开启临时助手".into());
        }
        let mut correction = None;
        loop {
            let limit = self
                .remaining_steps
                .load(Ordering::Relaxed)
                .saturating_sub(2)
                .min(8);
            if limit == 0 {
                return Err("自动拆分至少需要规划、子任务、汇总三次模型调用".into());
            }
            let definitions = [team::schema(lead, snapshot, limit, correction.is_some())];
            let base = snapshot.skill_instructions(&lead.instructions, input, lead.preferences);
            let mut instructions = format!(
                "{base}\n现在只做任务规划。必须只调用一次 plan_tasks，按职责拆为 1 到 {limit} 个具体任务。独立任务并行处理，明确各自文件边界。审查设 read_only=true，无写权限者只安排分析。子任务按项目授权执行，最后由你负责验证汇总。{}",
                self.plan_members(lead, snapshot, false)?
            );
            if let Some(reason) = &correction {
                instructions.push_str(&format!(
                    "\n上次请求未执行 · {reason}。请在完整计划中修正，保留其余分工。"
                ));
            }
            let prompt =
                json!({"type":"message","role":"user","content":format!("{input}\n{dialogue}")});
            let messages = crate::conversation::window(
                &[prompt],
                lead.preferences,
                &instructions,
                &definitions,
                lead.model,
                false,
            )?;
            self.check_budget(lead)?;
            self.remaining_steps.fetch_sub(1, Ordering::Relaxed);
            let step = self.store.begin_step(
                self.run_id,
                lead.agent_id,
                crate::store::StepKind::Plan,
                "plan_tasks",
                None,
                Some(lead.model),
            )?;
            let permit = self
                .resources
                .permit(lead.agent_id, lead.preferences.max_parallel)
                .await?;
            let request = self.client.request(permit).await?;
            let output = request
                .complete(ModelInput {
                    model: lead.model,
                    instructions: instructions.as_str().into(),
                    input: messages.as_slice().into(),
                    effort: lead.preferences.effort_for(lead.model),
                    tools: definitions.as_slice().into(),
                    partial: None,
                })
                .await;
            drop(request);
            let items = match output.and_then(|reply| {
                self.meter(
                    step,
                    lead.agent_id,
                    &reply,
                    instructions.len() + serde_json::to_vec(&messages)?.len(),
                )?;
                Ok(reply.items)
            }) {
                Ok(items) => items,
                Err(error) => {
                    self.store
                        .update_step(step, "failed", Some(&error.to_string()))?;
                    return Err(error);
                }
            };
            let calls: Vec<_> = items
                .iter()
                .filter(|item| item["type"] == "function_call")
                .collect();
            let raw = match calls.as_slice() {
                [call]
                    if call["name"] == "plan_tasks"
                        && call["status"].as_str().is_none_or(|s| s == "completed") =>
                {
                    call["arguments"]
                        .as_str()
                        .map(str::to_owned)
                        .ok_or("缺少计划参数")
                }
                [] => items
                    .iter()
                    .find_map(assistant_text)
                    .ok_or("未收到拆分计划"),
                _ => Err("规划只能提交一次 plan_tasks"),
            };
            let parsed = raw.map_err(str::to_owned).and_then(|text| {
                let raw = text
                    .trim()
                    .trim_start_matches("\x60\x60\x60json")
                    .trim_end_matches("\x60\x60\x60")
                    .trim();
                team::generated_plan(raw, input, &snapshot.delegate_targets)
            });
            let stages = match parsed {
                Ok(stages) => stages,
                Err(reason) => {
                    self.store.update_step(step, "failed", Some(&reason))?;
                    if correction.is_some() || limit < 2 || self.store.paused(self.run_id)? {
                        return Err(reason.into());
                    }
                    correction = Some(reason);
                    continue;
                }
            };
            let valid = if stages.len() > limit {
                Err("自动拆分超出本轮步数预算".into())
            } else {
                self.validate_plan(lead, &stages, snapshot)
            };
            if let Err(error) = valid {
                self.store
                    .update_step(step, "failed", Some(&error.to_string()))?;
                return Err(error);
            }
            self.store.update_step(
                step,
                "completed",
                Some(&format!("已拆分为 {} 项任务", stages.len())),
            )?;
            return Ok(stages);
        }
    }

    pub(super) fn preflight(
        &self,
        lead: &TurnContext<'_>,
        plan: &[Stage],
        snapshot: &tools::ToolSnapshot,
    ) -> Result<()> {
        self.validate_plan(lead, plan, snapshot)?;
        // 先检查整份计划的最低成本，避免预算注定不足时先运行一部分兄弟任务。
        // 恢复时已完成的节点由指纹验证后复用，不重复扣减。
        let completed = self
            .store
            .nodes(self.run_id)?
            .into_iter()
            .filter(|n| n.status == "completed")
            .map(|n| n.number)
            .collect::<BTreeSet<_>>();
        let minimum = 1 + plan
            .iter()
            .enumerate()
            .filter(|(i, _)| !completed.contains(&(i + 1)))
            .map(|(_, s)| {
                if s.temporary.as_ref().is_some_and(|r| r.independent_review) {
                    3
                } else if s.check.is_some() {
                    2
                } else {
                    1
                }
            })
            .sum::<usize>();
        if self.remaining_steps.load(Ordering::Relaxed) < minimum {
            return Err(
                format!("步骤上限不足以执行协作任务并汇总，至少还需 {minimum} 次模型请求").into(),
            );
        }
        self.store.start_graph(self.run_id, plan)?;

        Ok(())
    }
    pub(super) fn validate_plan(
        &self,
        lead: &TurnContext<'_>,
        stages: &[Stage],
        snapshot: &tools::ToolSnapshot,
    ) -> Result<()> {
        if stages.is_empty() || stages.len() > 8 || stages[0].parallel {
            return Err("拆分计划无效，请安排 1–8 项任务，第一项必须独立开始".into());
        }
        let edges = Stage::graph(stages)?;
        let mut checked = Vec::<BTreeSet<Option<i64>>>::new();
        for (stage, deps) in stages.iter().zip(edges) {
            // 调度首个节点前，先检查全部角色、技能和交付条件。
            let worker = self.worker(lead, snapshot, stage)?;
            let model = ModelRef::parse(&worker.settings.model);
            if stage.uses_only_context() && model.external_process() {
                return Err("外部 CLI 不能保证仅使用会话材料，请改用本地或 API 模型".into());
            }
            let space = stage.workspace_id.or(self.workspace_id);
            let mut inherited = deps
                .iter()
                .flat_map(|&d| checked[d].iter().copied())
                .collect::<BTreeSet<_>>();
            if stage.independent_review() && !inherited.contains(&space) {
                return Err("独立审查需要依赖当前目录内配置了交付文件检查的步骤".into());
            }
            if let Some(check) = &stage.check {
                if check.requires_command()
                    && (lead.preferences.verification.trim().is_empty()
                        || !snapshot.can_run_command())
                {
                    return Err("流程要求命令验收，请先在核心助手配置验证命令并授权运行命令".into());
                }
                if !model.supports_tools() {
                    return Err("交付文件检查需要支持工具调用的执行助手".into());
                }
                let policy = self.store.effective_tools(worker.id, lead.tools.project)?;
                if !policy.read_file || !policy.write_file || !snapshot.can_write() {
                    return Err("交付检查需要核心助手和执行助手共同授权读写".into());
                }
                inherited.insert(space);
            } else if stage.read_only && inherited.contains(&space) && !stage.uses_only_context() {
                let policy = self.store.effective_tools(worker.id, lead.tools.project)?;
                if !policy.read_file || !model.supports_tools() {
                    return Err(format!(
                        "{} 需要读取待审文件的权限和支持工具的模型",
                        worker.settings.name
                    )
                    .into());
                }
                if let Some(role) = &stage.temporary
                    && role.independent_review
                    && ((role.step_limit > 0 && role.step_limit < 3)
                        || (worker.settings.preferences.step_limit > 0
                            && worker.settings.preferences.step_limit + self.bonus < 3))
                {
                    return Err("独立审查至少需要读取、取证和裁决三步".into());
                }
                if stage
                    .temporary
                    .as_ref()
                    .is_some_and(|role| role.step_limit == 1)
                    || (worker.settings.preferences.step_limit == 1 && self.bonus == 0)
                {
                    return Err(
                        format!("{} 至少需要读取文件和提交裁决两步", worker.settings.name).into(),
                    );
                }
            }
            checked.push(inherited);
        }
        Ok(())
    }
}
