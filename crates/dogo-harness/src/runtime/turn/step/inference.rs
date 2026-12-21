//! 推理前检查暂停状态，获取全局并发名额和工具快照，再按模型上下文裁剪消息。
//! 请求对象拥有并发名额，dogo-agent 完成推理后立即释放。
use super::{
    MessageHistory, StepControls, StepProgress, StepResult, StepState, TurnContext, TurnRunner,
};
use crate::agent::Policy;
use crate::context::visible_record;
use crate::events::step_log::StepLog;
use crate::events::{RunActor, RunEventKind};
use crate::llm::ModelRequest;
use crate::runtime::images::ImageMode;
use dogo_agent::Prepared;
use dogo_ai::{Message, Model, ModelInput};
use serde_json::{Value, json};

impl<'r> TurnRunner<'r> {
    pub fn has_model(&self, id: &str) -> bool {
        self.client.choices().0.iter().any(|model| model.id == id)
    }

    /// 流程额外发起的单次推理同样占用并发名额，由宿主发布事件、计量并记录失败。
    pub async fn infer(
        &self,
        agent_id: i64,
        step: i64,
        input: ModelInput<'_>,
    ) -> StepResult<Vec<Message>> {
        let result = async {
            let size = input.instructions.len() + serde_json::to_vec(&*input.input)?.len();
            let request = self.client.request().await?;
            let actor = Some(RunActor::new(agent_id, false, None));
            let observer = self.observer();
            observer.publish(actor.clone(), RunEventKind::InferenceStarted);
            let output = request.complete(input).await;
            observer.publish(
                actor,
                RunEventKind::InferenceFinished {
                    failed: output.is_err(),
                },
            );
            drop(request);
            let reply = output?;
            self.record_usage(step, &reply, size)?;
            StepResult::Ok(reply.items)
        }
        .await;
        if let Err(error) = &result {
            self.store
                .update_step(step, "failed", Some(&error.to_string()))?;
        }
        result
    }

    pub(super) async fn prepare_inference<'a>(
        &self,
        context: &'a TurnContext<'_>,
        history: &MessageHistory,
        input: &str,
        failures: &mut StepProgress,
        mut controls: Option<&mut (dyn StepControls + 'static)>,
    ) -> StepResult<Prepared<'a, ModelRequest<'r>, StepState>>
    where
        'r: 'a,
    {
        self.check_pause()?;
        let mut request = self.client.request().await?;
        if context.tools.temporary.is_some() {
            request.pin_model();
        }
        context.tools.check_temporary()?;

        let images = ImageMode::for_step(self.client, context, history.messages());
        let (prompt, mut snapshot) = self
            .prepare_step(
                context,
                input,
                failures,
                images.tool(),
                controls.as_deref_mut(),
            )
            .await?;
        let super::super::StepPrompt {
            mut instructions,
            mut definitions,
            recall,
            ..
        } = prompt;
        let original = crate::context::model_history(context, history.messages());
        let original = match &controls {
            Some(controls) => controls.messages(context, original, input),
            None => original,
        };
        let mut messages = crate::context::window(
            &original,
            context.preferences,
            &instructions,
            &definitions,
            context.model,
            context
                .review_files
                .as_ref()
                .is_some_and(|files| !files.is_empty()),
        )?;
        let omitted = original.len().saturating_sub(messages.len());
        if recall && omitted > 0 {
            add_excerpts(
                &original[..omitted],
                &mut instructions,
                &messages,
                &definitions,
                context.preferences.context_kib,
            )?;
        }
        let effort = context.preferences.effort_for(context.model);
        // 先裁剪历史，再解析引用。附件不写入普通文本窗口、审计或断点。
        if let Some(chat) = context.conversation_id {
            images.apply(
                self.store,
                chat,
                &mut messages,
                &mut definitions,
                &mut snapshot,
                &mut request,
            )?;
        }
        let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
        let detail = json!({
            "input_bytes": size,
            "omitted": omitted,
            "quick": context.preferences.quick,
            "effort": effort
        })
        .to_string();
        let model_step = self.store.begin_step(
            self.run_id,
            context.agent_id,
            crate::store::StepKind::Model,
            context.model,
            None,
            Some(&detail),
        )?;
        Ok(Prepared {
            model: request,
            input: ModelInput {
                model: context.model,
                instructions: instructions.into(),
                input: messages.into(),
                effort,
                tools: definitions.into(),
                // 通用循环用本次推理独享的 TextSink 转发正文事件。
                partial: None,
            },
            state: StepState {
                recall,
                snapshot,
                model_step,
                size,
            },
        })
    }
}

fn add_excerpts(
    earlier: &[Value],
    instructions: &mut String,
    messages: &[Value],
    definitions: &[Value],
    context_kib: usize,
) -> StepResult<()> {
    let omitted = earlier.len();
    let mut lines = vec![];
    for (index, item) in earlier.iter().enumerate().rev() {
        if let Some((role, text)) = visible_record(item) {
            let excerpt = text
                .split_whitespace()
                .take(35)
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect::<String>();
            lines.push(format!("[{}] {role} {excerpt}", index + 1));
        }
        if lines.len() >= 12 {
            break;
        }
    }
    lines.reverse();
    let summary = format!(
        "\n早期对话摘录，仅供参考。省略了 {omitted} 条记录，可使用 recall_history 重读。\n{}",
        lines.join("\n")
    );
    let window_bytes = context_kib * 1024;
    let size = serde_json::to_vec(&(&instructions, &messages, &definitions))?.len();
    let room = if window_bytes == 0 {
        4096
    } else {
        window_bytes.saturating_sub(size + 64).min(4096)
    };
    if room >= 150 {
        instructions.push_str(&summary[..summary.floor_char_boundary(room.min(summary.len()))]);
    }

    Ok(())
}
