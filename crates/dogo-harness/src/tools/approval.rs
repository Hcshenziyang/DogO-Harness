//! 回合独占审批通道。每张卡片只能回答服务端保存的一次调用，不能替换参数。
//! 并行请求按编号排队。取消、超时或执行结束时由 Active 移除。
use super::{SUPERSEDED, outcome::fatal, router::Call};
use crate::config::ToolSource;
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
                target: None,
                ..
            }
        )
    }
}

#[derive(Default)]
pub(crate) struct ApprovalGate {
    slots: Mutex<BTreeMap<u64, Pending>>,
}

struct Pending {
    card: Value,
    once: bool,
    superseded: tokio_util::sync::CancellationToken,
    answer: Option<oneshot::Sender<Option<String>>>,
}

pub(super) struct Active<'a>(&'a ApprovalGate, u64);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.slots.lock().unwrap().remove(&self.1);
    }
}

impl ApprovalGate {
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
        let mut slots = self.slots.lock().unwrap();
        let Some(pending) = slots.get_mut(&id) else {
            return false;
        };
        if pending.superseded.is_cancelled() || (pending.once && scope != "once") {
            return false;
        }
        pending
            .answer
            .take()
            .is_some_and(|tx| tx.send(allow.then(|| scope.to_owned())).is_ok())
    }

    pub(super) async fn request(
        &self,
        call: &Call<'_>,
        approval: Approval<'_>,
    ) -> Result<(Active<'_>, String), ToolError> {
        let actor = call.tools;
        let rule = call.approval_rule;
        let once = rule.is_some() || !approval.allows_grant();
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
            },
        );
        let active = Active(self, id);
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
            Ok(Ok(Some(scope))) => Ok((active, scope)),
            Ok(Ok(None)) => Err(ToolError::not_executed(
                "用户拒绝了本次操作，未执行。请勿重试。",
            )),
            _ => Err(ToolError::not_executed("审批超时或已取消，未执行")),
        }
    }
}
