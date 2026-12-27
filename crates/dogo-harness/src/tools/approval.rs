//! 回合独占审批通道。每张卡片只能回答服务端保存的一次调用，不能替换参数。
//! 并行请求按编号排队。取消、超时或执行结束时由 Active 移除。
use super::{SUPERSEDED, outcome::fatal, router::Call};
use crate::config::ToolSource;
use crate::events::{ApprovalDecision, RunActor, RunEventKind, RunObserver};
use dogo_agent::{Event, ToolError};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Mutex, time::Duration};
use tokio::{sync::oneshot, time::timeout};

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Approval<'a> {
    Command {
        command: &'a str,
        directory: &'a str,
        isolated: bool,
        background: bool,
        host_access: bool,
        target: Option<String>,
    },
    Tool {
        source: ToolSource,
        tool: &'a str,
        arguments: String,
        directory: Option<&'a str>,
    },
}

impl Approval<'_> {
    /// 只有普通前台本地命令能沿用之前的临时授权范围。策略要求确认时一律仅限本次。
    fn allows_grant(&self) -> bool {
        matches!(
            self,
            Self::Command {
                background: false,
                host_access: false,
                target: None,
                ..
            }
        )
    }
}

#[derive(Default)]
pub(crate) struct ApprovalGate {
    pub(crate) window: super::computer::WindowGate,
    slots: Mutex<BTreeMap<u64, Pending>>,
    observer: Option<RunObserver>,
}

struct Pending {
    card: Value,
    once: bool,
    superseded: tokio_util::sync::CancellationToken,
    answer: Option<oneshot::Sender<Option<String>>>,
    actor: Option<RunActor>,
    resolved: bool,
}

pub(super) struct Active<'a> {
    gate: &'a ApprovalGate,
    id: u64,
    actor: Option<RunActor>,
    resolved: bool,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        let resolved = self
            .gate
            .slots
            .lock()
            .unwrap()
            .remove(&self.id)
            .is_some_and(|pending| pending.resolved);
        if !self.resolved
            && !resolved
            && let Some(observer) = &self.gate.observer
        {
            observer.publish(
                self.actor.clone(),
                RunEventKind::ApprovalResolved {
                    id: self.id,
                    decision: ApprovalDecision::Closed,
                },
            );
        }
    }
}

impl ApprovalGate {
    pub(crate) fn observed(observer: RunObserver) -> Self {
        Self {
            window: Default::default(),
            slots: Default::default(),
            observer: Some(observer),
        }
    }

    fn current(slots: &BTreeMap<u64, Pending>) -> Option<(&u64, &Pending)> {
        slots.iter().min_by_key(|(_, p)| p.answer.is_none())
    }

    /// 轮询只比较步骤和待批状态，避免为每个活跃会话反复复制大段参数。
    pub(crate) fn revision(&self) -> Option<(u64, bool)> {
        let slots = self.slots.lock().unwrap();
        let (id, pending) = Self::current(&slots)?;
        Some((*id, pending.answer.is_some()))
    }

    pub(crate) fn progress(&self) -> Option<Value> {
        let slots = self.slots.lock().unwrap();
        let (_, pending) = Self::current(&slots)?;
        let mut card = pending.card.clone();
        card["pending"] = json!(pending.answer.is_some());
        Some(card)
    }

    pub(crate) fn decide(&self, id: u64, allow: bool, scope: &str) -> bool {
        let observer = self.observer.clone();
        let mut slots = self.slots.lock().unwrap();
        let Some(pending) = slots.get_mut(&id) else {
            return false;
        };
        if pending.superseded.is_cancelled() || (pending.once && scope != "once") {
            return false;
        }
        let Some(answer) = pending.answer.take() else {
            return false;
        };
        pending.resolved = true;
        let sent = answer.send(allow.then(|| scope.to_owned())).is_ok();
        if let Some(observer) = observer {
            let decision = if !sent {
                ApprovalDecision::Closed
            } else if allow {
                ApprovalDecision::Approved {
                    scope: scope.to_owned(),
                }
            } else {
                ApprovalDecision::Denied
            };
            observer.publish(
                pending.actor.clone(),
                RunEventKind::ApprovalResolved { id, decision },
            );
        }
        sent
    }

    pub(super) async fn request(
        &self,
        call: &Call<'_>,
        approval: Approval<'_>,
    ) -> Result<(Active<'_>, String), ToolError> {
        self.window.access.release();
        let actor = call.tools;
        let rule = call.approval_rule;
        let once = rule.is_some() || !approval.allows_grant();
        let run_actor = Some(RunActor::new(
            actor.agent_id,
            actor.delegated,
            actor.temporary.as_ref().map(|role| role.role.clone()),
        ));
        // 恢复任务会新建步骤。沿用数据库步骤 ID，进程重启后旧卡片不会批准新调用。
        let id = u64::try_from(call.step).map_err(fatal)?;
        let mut card = json!(approval);
        card["id"] = json!(id);
        card["once"] = json!(once);
        card["rule"] = json!(rule);
        card["agent_id"] = json!(actor.agent_id);
        card["temporary_role"] = json!(actor.temporary.as_ref().map(|r| &r.role));
        card["model"] = json!(actor.model);

        let (tx, rx) = oneshot::channel();
        self.slots.lock().unwrap().insert(
            id,
            Pending {
                card,
                once,
                superseded: actor.superseded.clone(),
                answer: Some(tx),
                actor: run_actor.clone(),
                resolved: false,
            },
        );
        let mut active = Active {
            gate: self,
            id,
            actor: run_actor.clone(),
            resolved: false,
        };
        if let Some(observer) = &self.observer {
            let mut requested = self.slots.lock().unwrap().get(&id).unwrap().card.clone();
            requested["pending"] = json!(true);
            observer.publish(
                run_actor,
                RunEventKind::ApprovalRequested {
                    id,
                    card: requested,
                },
            );
        }
        call.events.emit(Event::ToolProgress {
            call_id: &call.request.call_id,
            message: "等待用户审批",
        });
        let answer = tokio::select! {
            biased;
            _ = actor.cancel.cancelled() => return Err(ToolError::not_executed("回合已取消，未执行")),
            _ = actor.superseded.cancelled() => return Err(ToolError::not_executed(SUPERSEDED)),
            result = timeout(Duration::from_secs(300), rx) => result,
        };
        match answer {
            Ok(Ok(Some(scope))) => {
                active.resolved = true;
                Ok((active, scope))
            }
            Ok(Ok(None)) => {
                active.resolved = true;
                Err(ToolError::not_executed(
                    "用户拒绝了本次操作，未执行。请勿重试。",
                ))
            }
            _ => Err(ToolError::not_executed("审批超时或已取消，未执行")),
        }
    }
}
