//! 规划和准入。一次性验证所有成员的能力与依赖，避免执行一部分后才发现计划不成立。
use super::{Flow, Result, Stage, TurnContext, team, tools};
use dogo_ai::{ModelInput, assistant_text};
use dogo_harness::agent::Policy;
use dogo_harness::model::ModelRef;
use dogo_harness::runtime::turn::StepLog;
use serde_json::json;
use std::collections::BTreeSet;

impl Flow<'_> {
    pub(super) async fn split(
        &self,
        lead: &TurnContext<'_>,
        snapshot: &tools::ToolSnapshot,
        input: &str,
        dialogue: &str,
    ) -> Result<Vec<Stage>> {
        if snapshot.targets().is_empty() && !snapshot.allows_temporary() {
            return Err("需要授权固定助手或开启临时助手".into());
        }
        // 修正计划时仍需能够声明首次规划的交付条件和独立审查。
        let definitions = [team::schema(lead, snapshot, false, self.delivery)];
        let mut correction = None;
        loop {
            self.check_pause()?;
            let base = snapshot.skill_instructions(&lead.instructions, input, lead.preferences);
            let mut instructions = format!(
                "{base}\n现在只做任务规划。必须只调用一次 plan_tasks，按职责拆为 1 到 {} 个具体任务。独立任务并行处理，明确各自文件边界。审查设 read_only=true，无写权限者只安排分析。子任务按助手授权执行，最后由你负责验证汇总。{}",
                dogo_harness::agent::SkillPlan::MAX_STAGES,
                self.plan_members(snapshot, false)?
            );
            if let Some(reason) = &correction {
                instructions.push_str(&format!(
                    "\n上次请求未执行 · {reason}。请在完整计划中修正，保留其余分工。"
                ));
            }
            let prompt =
                json!({"type":"message","role":"user","content":format!("{input}\n{dialogue}")});
            let messages = dogo_harness::runtime::turn::window(
                &[prompt],
                lead.preferences,
                &instructions,
                &definitions,
                lead.model,
                false,
            )?;
            let step = self.store.begin_step(
                self.run_id,
                lead.agent_id,
                dogo_storage::StepKind::Plan,
                "plan_tasks",
                None,
                Some(lead.model),
            )?;
            let items = self
                .infer(
                    lead.agent_id,
                    step,
                    ModelInput {
                        model: lead.model,
                        instructions: instructions.as_str().into(),
                        input: messages.as_slice().into(),
                        effort: lead.preferences.effort_for(lead.model),
                        tools: definitions.as_slice().into(),
                        partial: None,
                    },
                )
                .await?;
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
                team::generated_plan(raw)
            });
            let stages = match parsed {
                Ok(stages) => stages,
                Err(reason) => {
                    self.store.update_step(step, "failed", Some(&reason))?;
                    if correction.is_some() {
                        return Err(reason.into());
                    }
                    correction = Some(reason);
                    continue;
                }
            };
            if let Err(error) = self.validate_plan(lead, &stages, snapshot) {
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
        self.store.start_graph(self.run_id, plan)?;

        Ok(())
    }
    pub(super) fn validate_plan(
        &self,
        lead: &TurnContext<'_>,
        stages: &[Stage],
        snapshot: &tools::ToolSnapshot,
    ) -> Result<()> {
        if stages.is_empty()
            || stages.len() > dogo_harness::agent::SkillPlan::MAX_STAGES
            || stages[0].parallel
        {
            return Err("拆分计划无效，请安排 1–8 项任务，第一项必须独立开始".into());
        }
        // 规划器、Skill 和直接委派也必须在第一个子任务启动前经过同一检查。
        for stage in stages {
            super::super::control::validate_stage(self.delivery, stage)?;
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
            let space = stage.workspace_id.or(self.workspace_id());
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
                let policy = self.store.tool_policy(worker.id)?;
                if !policy.read_file || !policy.write_file || !snapshot.can_write() {
                    return Err("交付检查需要核心助手和执行助手共同授权读写".into());
                }
                inherited.insert(space);
            } else if stage.read_only && inherited.contains(&space) && !stage.uses_only_context() {
                let policy = self.store.tool_policy(worker.id)?;
                if !policy.read_file || !model.supports_tools() {
                    return Err(format!(
                        "{} 需要读取待审文件的权限和支持工具的模型",
                        worker.settings.name
                    )
                    .into());
                }
            }
            checked.push(inherited);
        }
        Ok(())
    }
}
