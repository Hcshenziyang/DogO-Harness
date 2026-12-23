//! 本地推理按序列化字节估算文本开销。预留输出空间，图片单独计费，不以 base64 长度计费。
use dogo_ai::{Message, ModelInput};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) const BYTES_PER_TOKEN: usize = 3;

pub(super) struct Budget {
    pub limit: usize,
    pub overhead: usize,
}

impl Budget {
    pub fn new(instructions: &str, tools: &[Value], messages: &[Message]) -> dogo_ai::Result<Self> {
        let limit = std::env::var("DOGO_OMLX_CONTEXT_TOKENS")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|n| (4096..=4_000_000).contains(n))
            .unwrap_or(256_000);
        let images = messages
            .iter()
            .filter_map(|m| m["dogo_images"].as_array())
            .map(Vec::len)
            .sum::<usize>()
            .min(4);
        let overhead = serde_json::to_vec(&(instructions, tools))?
            .len()
            .div_ceil(BYTES_PER_TOKEN)
            + images * 4096
            + (limit / 8).min(16384);
        Ok(Self { limit, overhead })
    }

    pub fn bytes(&self, threshold: usize) -> usize {
        (self.limit * threshold / 256).saturating_sub(self.overhead) * BYTES_PER_TOKEN
    }
}

/// 降档只在当前回合内传播。模型请求释放并发许可后，下一步仍沿用较小预算。
#[derive(Default, Clone)]
pub(crate) struct Recovery {
    pressure: Arc<AtomicBool>,
    // 用户消息序号，而非绝对记录位置，压缩工具对后也能定位本轮（含 steer）。
    current_turn: usize,
    retried: bool,
}
impl Recovery {
    pub(super) fn for_input(&self, visible: &[Message]) -> Self {
        let current_turn = visible
            .iter()
            .filter(|m| m["role"] == "user")
            .enumerate()
            .filter(|(_, m)| m.get("dogo_steer").is_none())
            .map(|(i, _)| i)
            .last()
            .unwrap_or(0);
        Self {
            pressure: self.pressure.clone(),
            current_turn,
            retried: false,
        }
    }
    pub(super) fn constrained(&self) -> bool {
        self.pressure.load(Ordering::Relaxed)
    }

    pub(crate) fn reduce(
        &mut self,
        prompt: &mut ModelInput<'_>,
        error: &dogo_ai::Error,
    ) -> dogo_ai::Result<bool> {
        if self.retried
            || !crate::model::ModelRef::parse(prompt.model).compact_reads()
            || prompt.partial.is_some_and(|s| s.has_output())
        {
            return Ok(false);
        }
        let reason = error.to_string().to_ascii_lowercase();
        if !reason.contains("memory guard aborted this request mid-prefill")
            && !reason.contains("process memory limit exceeded")
        {
            return Ok(false);
        }
        let before = serde_json::to_vec(&*prompt.input)?.len();
        let mut smaller = prompt.input.to_vec();
        let target = (before / 2).min(144 * 1024);
        super::compact::compact(&mut smaller, 0, target)?;
        if self.current_turn > 0
            && serde_json::to_vec(&smaller)?.len() > target
            && let Some((index, _)) = smaller
                .iter()
                .enumerate()
                .filter(|(_, m)| m["role"] == "user")
                .nth(self.current_turn)
        {
            smaller.drain(..index);
        }
        if serde_json::to_vec(&smaller)?.len() >= before {
            return Ok(false);
        }
        prompt.input = smaller.into();
        self.retried = true;
        self.pressure.store(true, Ordering::Relaxed);
        Ok(true)
    }
}

/// 复用同一模型、原工具表和并发许可。只重试推理，不重放工具或重启 Agent Loop。
pub(crate) struct ContextRequest<M>(pub M, pub Option<Recovery>);

impl<M: dogo_ai::Model> dogo_ai::Model for ContextRequest<M> {
    async fn complete(&self, mut prompt: ModelInput<'_>) -> dogo_ai::Result<dogo_ai::Completion> {
        let Some(mut recovery) = self.1.clone() else {
            return self.0.complete(prompt).await;
        };
        let first = ModelInput {
            model: prompt.model,
            instructions: prompt.instructions.as_ref().into(),
            input: prompt.input.as_ref().into(),
            tools: prompt.tools.as_ref().into(),
            effort: prompt.effort,
            partial: prompt.partial,
        };
        match self.0.complete(first).await {
            Err(e) if recovery.reduce(&mut prompt, &e)? => {
                let mut reply = self.0.complete(prompt).await?;
                reply.retries += 1;
                Ok(reply)
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dogo_ai::{Completion, Model};
    use serde_json::json;
    use std::sync::Mutex;

    struct Guard(Mutex<Vec<usize>>);
    impl Model for Guard {
        async fn complete(&self, input: ModelInput<'_>) -> dogo_ai::Result<Completion> {
            self.0.lock().unwrap().push(input.input.len());
            Err("oMLX memory guard aborted this request mid-prefill".into())
        }
    }

    #[tokio::test]
    async fn second_memory_failure_stops_after_one_smaller_request() {
        let items = [
            json!({"role":"user","content":"旧".repeat(4000)}),
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":"新问题"}),
        ];
        let recovery = Recovery::default().for_input(&items);
        let request = ContextRequest(Guard(Mutex::default()), Some(recovery));
        let result = request
            .complete(ModelInput {
                model: "omlx/mock",
                input: items.as_slice().into(),
                ..Default::default()
            })
            .await;
        assert!(result.unwrap_err().to_string().contains("memory guard"));
        assert_eq!(*request.0.0.lock().unwrap(), [3, 1]);
    }
}
