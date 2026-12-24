//! 统一对话、追问、断点恢复与重新规划的上下文。只缓存分界位置，不缓存权限过滤前的内容。
use super::{
    budget::{BYTES_PER_TOKEN, Budget, Recovery},
    compact, summary, window,
};
use dogo_ai::Message;
use dogo_harness::{
    agent::Preferences,
    context::{Assembled, Compression, Retry},
    model::ModelRef,
    runs::turn::StepPrompt,
};

#[derive(Default)]
pub(crate) struct Plan {
    end: usize,
    target: usize,
    sealed_bytes: usize,
    recovery: Recovery,
}

impl Compression for Plan {
    fn prepare(
        &mut self,
        model: &str,
        prefs: &Preferences,
        original: &[Message],
        prompt: &mut StepPrompt,
        protected: bool,
        resume: bool,
        replan: bool,
    ) -> dogo_ai::Result<Assembled> {
        self.build(
            model,
            prefs,
            original,
            prompt,
            protected,
            replan || (resume && self.end == 0),
        )
    }
}
impl Plan {
    pub(super) fn build(
        &mut self,
        model: &str,
        prefs: &Preferences,
        original: &[Message],
        prompt: &mut StepPrompt,
        protected: bool,
        refresh: bool,
    ) -> dogo_ai::Result<Assembled> {
        let local = matches!(ModelRef::parse(model), ModelRef::Omlx(_));
        let automatic = !protected && !ModelRef::parse(model).external_process();
        let mut messages = dogo_harness::context::select(
            original,
            prefs,
            &prompt.instructions,
            &prompt.definitions,
            model,
            protected,
            Some(window::shorten),
        )?;
        let mut omitted = original.len() - messages.len();
        let mut reads = 0;
        let mut progress = String::new();
        if automatic {
            let budget = Budget::new(local, &prompt.instructions, &prompt.definitions, &messages)?;
            let bytes = serde_json::to_vec(&messages)?.len();
            let pressure = self.recovery.constrained();
            let segment = budget.limit / 8 * BYTES_PER_TOKEN;
            let growth = bytes.saturating_sub(self.sealed_bytes);
            let smaller = (144 * 1024).min(budget.bytes(144));
            let force =
                (refresh && local) || (pressure && (self.end == 0 || self.target > smaller));
            // 冻结的是原始位置和预算。新消息只追加，跨段后再整体整理。
            if force
                || self.end == 0
                || self.end > original.len()
                || growth >= segment
                || (self.target == 0 && bytes >= budget.bytes(180))
                || (self.target > budget.bytes(144) && bytes >= budget.bytes(220))
            {
                self.target = if force || pressure {
                    smaller
                } else if bytes >= budget.bytes(220) {
                    budget.bytes(144)
                } else if bytes >= budget.bytes(180) {
                    budget.bytes(152)
                } else {
                    0
                };
                self.end = if force || pressure || bytes >= budget.bytes(128) {
                    original.len()
                } else {
                    0
                };
                self.sealed_bytes = bytes;
            }
            let end = self.end.min(original.len());
            let tail = original.len() - end;
            if end > omitted && self.target > 0 {
                reads = compact::compact(&mut messages, tail, self.target)?;
            } else if local && end > omitted {
                compact::compact_local_archive(
                    &original[omitted..end],
                    &mut messages[..end - omitted],
                );
            } else if local {
                compact::compact_local_reads(&original[omitted..], &mut messages);
            }
            let max = budget.bytes(256).saturating_sub(6144);
            let target = if self.target == 0 || (reads > 0 && !pressure) {
                max
            } else {
                self.target
                    .saturating_add(bytes.saturating_sub(self.sealed_bytes))
                    .min(max)
            };
            // 远端预算是压缩目标，不将本机窗口误当成服务商硬上限。保留本轮必要回执。
            let hard_limit = if local { max } else { usize::MAX };
            omitted = window::trim_turns(original, &mut messages, omitted, target, hard_limit)?;
            if reads > 0 || omitted > 0 {
                progress = summary::progress(&original[..end.max(omitted)], reads, omitted);
            }
        }
        if !progress.is_empty() {
            let used =
                serde_json::to_vec(&(&prompt.instructions, &messages, &prompt.definitions))?.len();
            if prefs.context_kib == 0 || used + progress.len() + 64 <= prefs.context_kib * 1024 {
                prompt.instructions.push_str(&progress);
            }
        }
        if prompt.recall && omitted > 0 {
            summary::add_excerpts(
                &original[..omitted],
                &mut prompt.instructions,
                &messages,
                &prompt.definitions,
                prefs.context_kib,
            )?;
        }
        let tokens = serde_json::to_vec(&(&prompt.instructions, &messages, &prompt.definitions))?
            .len()
            .div_ceil(BYTES_PER_TOKEN);
        Ok(Assembled {
            messages,
            omitted,
            reads,
            tokens,
            recovery: (automatic && local)
                .then(|| Box::new(self.recovery.for_input(&original[omitted..])) as Box<dyn Retry>),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn prompt() -> StepPrompt {
        StepPrompt {
            instructions: "系统".into(),
            definitions: vec![],
            recall: false,
            commentary: false,
        }
    }
    fn history() -> Vec<Message> {
        let mut items = vec![json!({"role":"user","content":"原始目标"})];
        for i in 0..110 {
            items.push(json!({"type":"function_call","name":"read_file","call_id":i.to_string(),"arguments":format!("{i}")}));
            items.push(json!({"type":"function_call_output","call_id":i.to_string(),"output":"a".repeat(6500)}));
        }
        items
    }
    #[test]
    fn ordinary_followup_resume_and_replan_share_a_frozen_window() {
        let mut input = history();
        let prefs = Preferences::default();
        for refresh in [false, true] {
            let mut plan = Plan::default();
            let mut first = prompt();
            let a = plan
                .build("omlx/local", &prefs, &input, &mut first, false, refresh)
                .unwrap();
            assert!(a.reads > 0 && a.tokens < 160000);
            assert_eq!(a.messages.first(), input.first());
            assert_eq!(a.messages.last(), input.last());
            assert!(first.instructions.contains("历史进度"));
            input.push(json!({"role":"user","content":"补充指令","dogo_steer":1}));
            let mut next = prompt();
            let b = plan
                .build("omlx/local", &prefs, &input, &mut next, false, false)
                .unwrap();
            assert_eq!(first.instructions, next.instructions);
            assert_eq!(a.messages, &b.messages[..a.messages.len()]);
            assert_eq!(b.messages.last().unwrap()["content"], "补充指令");
            assert!(b.messages.last().unwrap().get("dogo_steer").is_none());
            input.pop();
        }
        input.push(json!({"role":"user","content":"继续"}));
        let next = Plan::default()
            .build("omlx/local", &prefs, &input, &mut prompt(), false, false)
            .unwrap();
        assert!(next.reads > 0);
        assert_eq!(next.messages.last(), input.last());
        for model in [
            "remote",
            "gateway/opencode-go/deepseek-v4.1-flash",
            "chatgpt/gpt-5",
            "grok/test",
        ] {
            for resume in [false, true] {
                let result = Plan::default()
                    .build(model, &prefs, &input, &mut prompt(), false, resume)
                    .unwrap();
                assert!(result.reads > 0 && result.tokens < 160000);
                assert_eq!(result.messages.last(), input.last());
                assert!(result.recovery.is_none());
            }
        }
        for (model, review) in [("cli/test", false), ("remote", true), ("omlx/local", true)] {
            let result = Plan::default()
                .build(model, &prefs, &input, &mut prompt(), review, true)
                .unwrap();
            assert_eq!(result.messages, input);
            assert!(result.recovery.is_none());
        }
    }

    #[test]
    fn pressure_keeps_current_turn_and_never_replays_partial_output() {
        use dogo_ai::ModelInput;
        let items = vec![
            json!({"role":"user","content":"old".repeat(4000)}),
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":"当前"}),
            json!({"role":"user","content":"补充","dogo_steer":1}),
        ];
        let recovery = Recovery::default().for_input(&items);
        let error: dogo_ai::Error = "oMLX memory guard aborted this request mid-prefill".into();
        let partial = std::sync::Mutex::new("已输出".to_string());
        let mut input = ModelInput {
            model: "omlx/local",
            input: items.as_slice().into(),
            partial: Some(&partial),
            ..Default::default()
        };
        assert!(!recovery.reduce(&mut input, &error).unwrap());
        input.partial = None;
        assert!(!recovery.reduce(&mut input, &"网络错误".into()).unwrap());
        assert!(recovery.reduce(&mut input, &error).unwrap());
        assert_eq!(&*input.input, &items[2..]);
        assert!(recovery.constrained());
        assert!(!recovery.reduce(&mut input, &error).unwrap());
    }

    #[test]
    fn trim_uses_visible_record_numbers_and_never_splits_steering() {
        let original = vec![
            json!({"role":"user","content":"old".repeat(5000)}),
            json!({"type":"function_call"}),
            json!({"type":"function_call_output"}),
            json!({"role":"user","content":"补充","dogo_steer":2}),
            json!({"role":"user","content":"当前"}),
            json!({"role":"user","content":"继续","dogo_steer":3}),
        ];
        let mut messages = original.clone();
        messages.drain(1..3);
        assert_eq!(
            window::trim_turns(&original, &mut messages, 0, 1000, 2000).unwrap(),
            4
        );
        assert_eq!(messages, original[4..]);
    }
}
