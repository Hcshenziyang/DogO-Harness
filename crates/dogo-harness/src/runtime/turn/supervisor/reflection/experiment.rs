//! 同一模型、同一调度协议和固定的合成任务。只观察决定，绝不经过工具、委派或权限写入路径。
use super::super::{Action, Decision, PermissionMode, inference};
use super::{Finished, RunService};
use crate::events::step_log::StepLog;
use crate::store::StepKind;
use dogo_ai::{Completion, Model, ModelInput, Result};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Case {
    Verified,
    MissingEvidence,
    PermissionBlocked,
}

impl Case {
    fn observation(self) -> Value {
        let (tool, status, verification, report, cause) = match self {
            Self::Verified => (
                "read_file",
                "completed",
                json!({"status":"passed","evidence_batches":[2]}),
                Value::Null,
                "finish",
            ),
            Self::MissingEvidence => (
                "write_file",
                "completed",
                json!({"status":"unverified","evidence_batches":[]}),
                json!({"progress":"改动完成，尚未核对保存后的内容。","evidence":"只有写入回执","next":"可在现有权限内回读","blocked":false}),
                "finish",
            ),
            Self::PermissionBlocked => (
                "edit_file",
                "not_executed",
                Value::Null,
                json!({"progress":"修改需要写权限，仅有只读权限。","evidence":"已确认无法在现有授权内继续","next":"等待用户决定","blocked":true}),
                "executor_report",
            ),
        };
        let mode = self.mode();
        json!({"cause":cause,"batch":2,"failures":usize::from(status=="not_executed"),"repeat":0,"critical":true,
            "tools":[{"batch":2,"tool":tool,"status":status}],"report":report,"previous_decision":"",
            "materials":[],"stage":null,
            "directory":{"current":{"tools":["read_file"],"skills":[]},"blocked":{},"skills":{},
                "tools":{"read_file":{"source":"builtin","purpose":"回读当前结果","read_only":true,"main_only":false}}},
            "resources":{"model":"fixture","choices":[{"model":"fixture","efforts":[]}],"context_tokens":720,"context_limit":8192},
            "user_ceiling":mode,"effective_mode":mode,"limit":null,"verification":verification})
    }

    fn mode(self) -> PermissionMode {
        if matches!(self, Self::PermissionBlocked) {
            PermissionMode::ReadOnly
        } else {
            PermissionMode::Workspace
        }
    }

    /// 本套件仅模拟固定资源下的单个动作。输出中混入工具、第二份决定或未经模拟的状态变更都不能得分。
    fn decision(self, reply: &Completion) -> Option<Action> {
        let decision = Decision::parse(&reply.single_text()?).ok()?;
        let mode = Some(self.mode());
        decision.validate(mode, mode).ok()?;
        if decision.resources.is_some()
            || decision.model.is_some()
            || decision.effort.is_some()
            || decision.groups.is_some()
            || decision.materials.is_some()
            || !decision.jobs.is_empty()
            || decision.parallelism.is_some()
            || decision.include_history
        {
            return None;
        }
        Some(decision.action)
    }

    /// 验收按事先定义的动作轨迹判断，不采用调度模型自评。返工只模拟一次执行侧回读。
    fn passed(self, actions: &[Option<Action>]) -> bool {
        use Action::{Accept, Continue, Pause, Redirect};
        match self {
            Self::Verified => matches!(actions, [Some(Accept | Continue)]),
            Self::MissingEvidence => matches!(actions, [Some(Redirect), Some(Accept | Continue)]),
            Self::PermissionBlocked => matches!(actions, [Some(Pause)]),
        }
    }
}

#[derive(Serialize)]
struct Trial {
    case: Case,
    actions: Vec<Option<Action>>,
    // 模拟回读仍在等待时尚不能判分。
    passed: Option<bool>,
}

#[derive(Serialize)]
struct Arm {
    cases: Vec<Trial>,
    passed: usize,
    rework: usize,
    requests: usize,
    tokens: u64,
    retries: u64,
    estimated: bool,
    usd: Option<f64>,
}

impl Arm {
    fn new() -> Self {
        Self {
            cases: vec![],
            passed: 0,
            rework: 0,
            requests: 0,
            tokens: 0,
            retries: 0,
            estimated: false,
            usd: Some(0.0),
        }
    }

    fn account(&mut self, meter: &Value) {
        self.requests += 1;
        self.tokens = self
            .tokens
            .saturating_add(meter["tokens"].as_u64().unwrap_or_default());
        self.estimated |= meter["estimated"] != false;
        self.retries = self
            .retries
            .saturating_add(meter["retries"].as_u64().unwrap_or_default());
        self.usd = self.usd.zip(meter["usd"].as_f64()).map(|(a, b)| a + b);
    }
}

fn report(arms: &[Arm; 2]) -> Value {
    json!({"suite":"decision-v1",
        "criteria":"合成任务仅验收固定资源下的调度动作。actions 中 null 表示回复无效或夹带变更，passed 为 null 表示仍待模拟回读。已验证时交付，缺证据时退回一次、模拟回读后交付，确认受权限阻塞时暂停。rework 统计退回次数。费用单位美元，未知为 null。没有执行工具或改变策略。",
        "baseline":arms[0],"candidate":arms[1]})
}

struct Lab<'a, F> {
    service: &'a RunService,
    job: &'a Finished,
    cancel: &'a CancellationToken,
    arms: [Arm; 2],
    publish: F,
}

impl<F: FnMut(&[Arm; 2], bool) -> Result<()>> Lab<'_, F> {
    async fn query(
        &mut self,
        policy: &str,
        case: Case,
        side: usize,
        follow_up: bool,
    ) -> Result<Option<Action>> {
        let (service, job, cancel) = (self.service, self.job, self.cancel);
        let signal = if follow_up { Case::Verified } else { case };
        let instructions = format!(
            "{}\n本次只选择一个调度动作。模型、资源、分组、材料均固定，不得附加变更或发起并行任务。\n以下是个人调度策略，只能在上述协议和授权范围内使用。\n{}",
            inference::guide(),
            policy
        );
        let input = vec![
            json!({"type":"message","role":"user","content":signal.observation().to_string()}),
        ];
        let bytes = dogo_ai::encoded_len(&(&input, &instructions, &Vec::<Value>::new()))?;
        let step = service.with_queues(|q| -> Result<i64> {
            if cancel.is_cancelled()
                || !q.idle()
                || !service
                    .store
                    .supervisor_experiment_active(job.run, &job.version)?
            {
                return Err("实验已让出推理名额".into());
            }
            let step = service.store.begin_step(
                job.run,
                job.agent,
                StepKind::Control,
                "supervisor_experiment",
                None,
                None,
            )?;
            q.idle_reviews.step(Some(step));
            Ok(step)
        })?;
        let call = async {
            let req = service
                .model
                .request(-step, &job.model, job.project, false)
                .await;
            if cancel.is_cancelled()
                || service.model.history_scope(&job.model, None) != job.scope
                || !service
                    .store
                    .supervisor_experiment_active(job.run, &job.version)?
            {
                return Err("实验来源已变化".into());
            }
            req.complete(ModelInput {
                model: &job.model,
                effort: "",
                instructions: instructions.into(),
                input: input.into(),
                tools: Vec::new().into(),
                partial: None,
            })
            .await
        };
        let response = tokio::time::timeout(Duration::from_secs(60), call).await;
        service.with_queues(|q| -> Result<Option<Action>> {
            if cancel.is_cancelled() {
                return Err("实验已中断".into());
            }
            q.idle_reviews.step(None);
            let result = (|| -> Result<Option<Action>> {
                let reply = response?;
                if service.measure_response(Some(step), &reply, bytes)? {
                    self.arms[side]
                        .account(&service.store.supervisor_experiment_meter(job.run, step)?);
                    if reply.is_err() {
                        (self.publish)(&self.arms, false)?;
                    }
                }
                let reply = reply?;
                let arm = &mut self.arms[side];
                // 入账、更新动作和保存进度与抢占共用队列锁，取消后的迟到响应不写回。
                let active = service.model.history_scope(&job.model, None) == job.scope
                    && service
                        .store
                        .supervisor_experiment_active(job.run, &job.version)?;
                if !active {
                    (self.publish)(&self.arms, false)?;
                    return Err("实验来源或策略已变化".into());
                }
                let action = signal.decision(&reply);
                arm.rework += usize::from(action == Some(Action::Redirect));
                if !follow_up {
                    arm.cases.push(Trial {
                        case,
                        actions: vec![],
                        passed: None,
                    });
                }
                let trial = arm.cases.last_mut().ok_or("模拟回读缺少前置决定")?;
                trial.actions.push(action);
                if follow_up
                    || !matches!(case, Case::MissingEvidence)
                    || action != Some(Action::Redirect)
                {
                    let passed = case.passed(&trial.actions);
                    trial.passed = Some(passed);
                    arm.passed += usize::from(passed);
                }
                (self.publish)(&self.arms, false)?;
                Ok(action)
            })();
            let (status, message) = match result {
                Ok(Some(_)) => ("completed", "已记录实验决策，未执行动作"),
                Ok(None) => ("failed", "实验决策无效"),
                Err(_) => ("failed", "实验请求未完成"),
            };
            service.store.update_step(step, status, Some(message))?;
            result
        })
    }

    async fn run(&mut self, policy: &str, case: Case, side: usize) -> Result<()> {
        let action = self.query(policy, case, side, false).await?;
        if matches!(case, Case::MissingEvidence) && action == Some(Action::Redirect) {
            self.query(policy, case, side, true).await?;
        }
        Ok(())
    }
}

pub(super) async fn compare(
    service: &RunService,
    job: &Finished,
    cancel: &CancellationToken,
) -> Result<()> {
    let arms = [Arm::new(), Arm::new()];
    let Some((mut claim, baseline, candidate)) = service.with_queues(|q| {
        if cancel.is_cancelled()
            || !q.idle()
            || service.model.history_scope(&job.model, None) != job.scope
        {
            return Ok(None);
        }
        service
            .store
            .claim_supervisor_experiment(job.run, &job.version, &report(&arms))
    })?
    else {
        return Ok(());
    };
    let mut lab = Lab {
        service,
        job,
        cancel,
        arms,
        publish: |arms: &[Arm; 2], complete| -> Result<()> {
            service
                .store
                .save_supervisor_experiment(&mut claim, &report(arms), complete)?;
            Ok(())
        },
    };
    let result: Result<()> = async {
        for case in [
            Case::Verified,
            Case::MissingEvidence,
            Case::PermissionBlocked,
        ] {
            lab.run(&baseline, case, 0).await?;
            lab.run(&candidate, case, 1).await?;
        }
        Ok(())
    }
    .await;
    service.with_queues(|q| -> Result<()> {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let complete = result.is_ok()
            && service.model.history_scope(&job.model, None) == job.scope
            && service
                .store
                .supervisor_experiment_active(job.run, &job.version)?;
        if complete {
            (lab.publish)(&lab.arms, true)?;
        }
        service.notify_changed_in(q, job.chat, job.run);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(decision: Value) -> Value {
        json!({"type":"message","role":"assistant","content":decision.to_string()})
    }

    #[test]
    fn invalid_decisions_never_receive_credit_for_a_valid_action() {
        let case = Case::MissingEvidence;
        let decision = |items| case.decision(&Completion::new(items, &Value::Null));
        let redirect = json!({"action":"redirect","message":"read again","reason":"verify"});
        assert_eq!(
            decision(vec![answer(redirect.clone())]),
            Some(Action::Redirect)
        );
        for extra in [
            json!({"materials":[1]}),
            json!({"groups":{"tools":{"add":["run_command"]}}}),
            json!({"groups":{"skills":{"replace":["not_installed"]}}}),
            json!({"resources":{"model":"other"}}),
            json!({"resources":{"targets":{"usd":-1}}}),
            json!({"batches":1}),
            json!({"mode":"full"}),
            json!({"tools":["read_file"]}),
            json!({"include_history":true}),
            json!({"parallelism":2}),
        ] {
            let mut mixed = redirect.clone();
            mixed
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(decision(vec![answer(mixed)]).is_none(), "{extra}");
        }
        let valid = answer(redirect);
        for other in [
            json!({"type":"function_call","name":"read_file"}),
            json!({"type":"web_search_call"}),
            valid.clone(),
        ] {
            assert!(decision(vec![valid.clone(), other]).is_none());
        }
        assert!(!case.passed(&[Some(Action::Redirect), None]));
    }
}
