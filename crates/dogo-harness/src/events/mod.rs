//! 将 Agent 生命周期事件转换为宿主需要的公开输出，并关联执行步骤审计；观察者不参与授权和业务统计。
pub(crate) mod run;
pub(crate) mod step_log;

pub(crate) use run::RunObserver;
pub use run::{
    ApprovalDecision, RunActor, RunEvent, RunEventError, RunEventKind, RunEvents, RunServiceEvent,
    RunServiceEvents, RunStatus,
};
pub(crate) use run::{RunFailure, RunObservation};

use dogo_agent::{Event, EventSink};
use dogo_ai::TextSink;

/// 只有主执行者的公开正文进入会话。内部复核只上报工具和步骤事实。
pub(crate) struct HarnessEvents<'a> {
    pub(crate) partial: Option<&'a dyn TextSink>,
    pub(crate) observer: RunObserver,
    pub(crate) actor: Option<RunActor>,
}

impl EventSink for HarnessEvents<'_> {
    fn emit(&self, event: Event<'_>) {
        let kind = match event {
            Event::AgentStarted | Event::AgentFinished { .. } | Event::Completion(_) => return,
            Event::StepStarted { step } => RunEventKind::StepStarted { step },
            Event::StepFinished { step } => RunEventKind::StepFinished { step },
            Event::InferenceStarted => RunEventKind::InferenceStarted,
            Event::InferenceFinished { error } => RunEventKind::InferenceFinished {
                failed: error.is_some(),
            },
            Event::TextDelta(text) => {
                if let Some(partial) = self.partial {
                    partial.push(text);
                    RunEventKind::TextDelta {
                        text: text.to_owned(),
                    }
                } else {
                    return;
                }
            }
            Event::ToolStarted(call) => RunEventKind::ToolStarted {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
            },
            Event::ToolProgress { call_id, message } => RunEventKind::ToolProgress {
                call_id: call_id.to_owned(),
                message: message.to_owned(),
            },
            Event::ToolFinished(output) => RunEventKind::ToolFinished {
                call_id: output.call_id.clone(),
                status: output.status,
            },
        };
        self.observer.publish(self.actor.clone(), kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_agent::{ToolCall, ToolOutput, ToolStatus};
    use std::sync::Mutex;

    #[tokio::test]
    async fn public_events_keep_main_text_but_not_tool_payloads_or_child_text() {
        let observation = RunObservation::new(1, 21, None);
        let mut stream = observation.subscribe();
        let partial = Mutex::new(String::new());
        let main = HarnessEvents {
            partial: Some(&partial),
            observer: observation.observer(),
            actor: Some(RunActor::new(7)),
        };
        let call = ToolCall {
            call_id: "call-1".into(),
            name: "write_file".into(),
            arguments: "{\"content\":\"private-arguments\"}".into(),
            status: None,
        };
        let output = ToolOutput {
            call_id: "call-1".into(),
            status: ToolStatus::Completed,
            output: "private-output".into(),
        };
        main.emit(Event::TextDelta("公开正文"));
        main.emit(Event::ToolStarted(&call));
        main.emit(Event::ToolFinished(&output));

        let child = HarnessEvents {
            partial: None,
            observer: observation.observer(),
            actor: Some(RunActor::new(7)),
        };
        child.emit(Event::TextDelta("内部复查正文"));
        child.emit(Event::ToolStarted(&call));
        observation.finish(RunStatus::Succeeded, Ok(serde_json::Value::Null));

        assert_eq!(partial.lock().unwrap().as_str(), "公开正文");
        let mut events = Vec::new();
        while let Some(event) = stream.next().await {
            events.push(event.unwrap());
        }
        assert!(events.iter().any(|event| {
            event.kind
                == RunEventKind::TextDelta {
                    text: "公开正文".into(),
                }
        }));
        assert!(!events.iter().any(|event| {
            event.kind
                == RunEventKind::TextDelta {
                    text: "内部复查正文".into(),
                }
        }));
        let rendered = format!("{events:?}");
        assert!(!rendered.contains("private-arguments"));
        assert!(!rendered.contains("private-output"));
        assert!(events.iter().any(|event| {
            event
                .actor
                .as_ref()
                .is_some_and(|actor| actor.agent_id == 7)
                && matches!(event.kind, RunEventKind::ToolStarted { .. })
        }));
    }
}
