//! 先自动预览长回执，调度者按需进一步缩减并决定历史范围。插件只对已授权的早期历史生成摘要。
use super::{
    Directive, Metrics, Mode,
    budget::{self, BYTES_PER_TOKEN},
    window,
};
use crate::runtime::turn::StepPrompt;
use dogo_ai::Message;
use serde_json::json;

pub type Factory = fn() -> Box<dyn Compression>;
pub struct CompressionInput<'a> {
    pub earlier: &'a [Message],
}
pub trait Compression: Send + Sync {
    fn summary(&self, input: CompressionInput<'_>) -> String;
}

pub(crate) struct Plan {
    plugin: Option<Box<dyn Compression>>,
    previous: Option<usize>,
}

pub(crate) struct Assembled {
    pub messages: Vec<Message>,
    pub omitted: usize,
    pub reads: usize,
    pub auto_reads: usize,
    pub tokens: usize,
    pub metrics: Metrics,
}

impl Plan {
    pub(crate) fn new(plugin: Option<Box<dyn Compression>>) -> Self {
        Self {
            plugin,
            previous: None,
        }
    }

    /// 只有实际提交的请求才作为增长基线，多次预检不能清空增长量。
    pub(crate) fn commit(&mut self, tokens: usize) {
        self.previous = Some(tokens);
    }

    pub(crate) fn assemble(
        &self,
        model: &str,
        original: &[Message],
        prompt: &StepPrompt,
        directive: Directive,
    ) -> dogo_ai::Result<Assembled> {
        let starts = window::turns(original);
        let omitted = if directive.mode == Mode::Summary
            && directive.keep_turns < starts.len().saturating_sub(1)
        {
            starts[starts.len() - 1 - directive.keep_turns]
        } else {
            0
        };
        let (mut messages, auto_reads) = window::for_model(original, model, omitted, prompt.recall);
        let limit = budget::input_limit(model);
        let target = match directive.target_tokens {
            0 => limit,
            requested => requested.min(limit),
        };
        let images = budget::image_tokens(&messages);
        let size = |items: &[Message]| -> dogo_ai::Result<usize> {
            Ok(
                dogo_ai::encoded_len(&(&prompt.instructions, items, &prompt.definitions))?
                    + images * BYTES_PER_TOKEN,
            )
        };

        // 当前批和历史批使用同一预览规则，容量和增长按实际提交的副本估算。
        let mut bytes = size(&messages)?;
        let target_bytes = target * BYTES_PER_TOKEN;
        let mut reads = auto_reads;
        if directive.mode != Mode::Keep && bytes > target_bytes {
            // Summary 保留指定的历史轮次及其预览。预算紧张时仅进一步收短当前轮回执。
            let start = if directive.mode == Mode::Summary {
                starts.last().copied().unwrap_or(0)
            } else {
                0
            };
            let (additional, reduction) = window::shorten(
                original,
                &mut messages[start - omitted..],
                start,
                bytes - target_bytes,
                prompt.recall,
            )?;
            reads += additional;
            bytes -= reduction;
        }
        if omitted > 0 {
            let room = target_bytes.saturating_sub(bytes);
            let prefix = &original[..omitted];
            if let Some((summary, added)) = self.summary(prefix, prompt.recall, room)? {
                messages.insert(0, summary);
                bytes += added;
            }
        }
        let tokens = bytes.div_ceil(BYTES_PER_TOKEN);
        let growth = tokens.saturating_sub(self.previous.unwrap_or(tokens));
        let metrics = Metrics {
            tokens,
            growth,
            limit,
            turns: starts.len(),
            reads: original
                .iter()
                .filter(|m| m["type"] == "function_call_output")
                .count(),
        };
        Ok(Assembled {
            messages,
            omitted,
            reads,
            auto_reads,
            tokens,
            metrics,
        })
    }

    /// 摘录属于历史数据，不能提升为系统指令，也不覆盖当前目标。最小构建仍可定位原文。
    fn summary(
        &self,
        earlier: &[Message],
        recall: bool,
        room: usize,
    ) -> dogo_ai::Result<Option<(Message, usize)>> {
        let count = earlier.len();
        let suffix = if recall {
            "，可用 recall_history 重读"
        } else {
            ""
        };
        let header = format!("早期记录 1 至 {count} 已整理{suffix}。以下历史仅供参考。");
        let message = |content| json!({"type":"message","role":"assistant","content":content});
        let short = message(header.clone());
        let base = dogo_ai::encoded_len(&short)? + 1;
        if room < base {
            return Ok(None);
        }
        let max = room.min(dogo_ai::encoded_len(earlier)?.saturating_sub(1));
        if base > max {
            return Ok(None);
        }
        if let Some(plugin) = &self.plugin {
            let text = plugin.summary(CompressionInput { earlier });
            let mut end = text.floor_char_boundary(text.len().min(max - base));
            while end > 0 {
                let full = message(format!("{header}{}", &text[..end]));
                let added = dogo_ai::encoded_len(&full)? + 1;
                if added <= max {
                    return Ok(Some((full, added)));
                }
                end = text.floor_char_boundary(end.saturating_sub(added - max));
            }
        }
        Ok(Some((short, base)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt() -> StepPrompt {
        StepPrompt {
            instructions: "系统指令".into(),
            definitions: vec![json!({"name":"recall_history"})],
            recall: true,
            commentary: true,
        }
    }

    fn user(text: &str) -> Message {
        json!({"type":"message","role":"user","content":text})
    }

    fn read(id: &str, text: &str) -> [Message; 2] {
        [
            json!({"type":"function_call","name":"read_file","call_id":id,"arguments":"{}"}),
            json!({"type":"function_call_output","call_id":id,"output":text}),
        ]
    }

    #[test]
    fn keep_reports_pressure_and_growth_without_silently_changing_history() {
        let mut plan = Plan::new(None);
        let mut input = vec![user("不可见的用户目标")];
        let initial = plan
            .assemble("omlx/local", &input, &prompt(), Directive::default())
            .unwrap();
        assert_eq!(initial.metrics.growth, 0);
        plan.commit(initial.tokens);
        input.push(json!({"type":"message","role":"assistant","content":"x".repeat(initial.metrics.limit * BYTES_PER_TOKEN)}));
        input.push(user("继续"));
        input.extend(read("a", "短回执"));
        let next = plan
            .assemble("omlx/local", &input, &prompt(), Directive::default())
            .unwrap();
        assert!(next.metrics.overflow());
        assert_eq!(next.metrics.growth, next.tokens - initial.tokens);
        let repeated = plan
            .assemble("omlx/local", &input, &prompt(), Directive::default())
            .unwrap();
        assert_eq!(repeated.metrics.growth, next.metrics.growth);
        assert_eq!(next.metrics.reads, 1);
        assert_eq!(next.metrics.turns, 2);
        assert_eq!(next.messages, input);
        let numbers = serde_json::to_value(next.metrics).unwrap();
        assert!(
            numbers
                .as_object()
                .unwrap()
                .values()
                .all(Message::is_number)
        );

        plan.commit(next.tokens);
        let reduced = plan
            .assemble("omlx/local", &input, &prompt(), next.metrics.fallback())
            .unwrap();
        assert!(!reduced.metrics.overflow());
        assert_eq!(reduced.metrics.growth, 0);
        assert_eq!(reduced.reads, 0);
        assert_eq!(reduced.omitted, 2);
        assert!(reduced.messages.ends_with(&input[2..]));
    }

    #[test]
    fn auto_preview_applies_to_new_and_retained_receipts_before_measuring() {
        let mut input = vec![user("上一轮")];
        input.extend(read("exact", &"a".repeat(8192)));
        input.extend(read("above", &"b".repeat(8193)));
        input.push(user("当前轮"));
        input.extend(read("new", &format!("头{}尾", "中间".repeat(2000))));
        let original = input.clone();
        for (plan, mode) in [
            (Plan::new(None), Mode::Keep),
            (Plan::new(Some(Box::new(Index))), Mode::Summary),
        ] {
            let view = plan
                .assemble(
                    "remote",
                    &input,
                    &prompt(),
                    Directive {
                        mode,
                        keep_turns: 1,
                        target_tokens: usize::MAX,
                    },
                )
                .unwrap();
            assert_eq!((view.omitted, view.auto_reads, view.reads), (0, 2, 2));
            assert_eq!(view.messages[..4], input[..4]);
            assert_eq!(view.messages[5..7], input[5..7]);
            for index in [4, 7] {
                let preview = view.messages[index]["output"].as_str().unwrap();
                assert!(preview.len() <= 4096);
                assert!(preview.contains(&format!("recall_history 重读记录 {}", index + 1)));
                assert_eq!(view.messages[index]["call_id"], input[index]["call_id"]);
            }
            let current = view.messages[7]["output"].as_str().unwrap();
            assert!(current.starts_with('头') && current.ends_with('尾'));
            let p = prompt();
            let expected = serde_json::to_vec(&(p.instructions, view.messages, p.definitions))
                .unwrap()
                .len();
            assert_eq!(view.metrics.tokens, expected.div_ceil(BYTES_PER_TOKEN));
            assert_eq!(input, original);
        }
    }

    #[test]
    fn tools_only_preserves_turns_current_steering_and_original_record_numbers() {
        let mut input = vec![
            user("早先的问题"),
            json!({"type":"message","role":"assistant","content":"回答"}),
            user("本轮目标"),
            json!({"type":"message","role":"assistant","content":"临时反馈","dogo_ephemeral":true}),
        ];
        input.extend(read("a", &format!("HEAD{}TAIL", "资料".repeat(2000))));
        input.extend(read("b", "最新回执"));
        input.push(json!({"role":"user","dogo_steer":1,"content":"本轮补充"}));
        let directive = Directive {
            mode: Mode::Tools,
            keep_turns: 0,
            target_tokens: 1024,
        };
        let view = Plan::new(None)
            .assemble("remote", &input, &prompt(), directive)
            .unwrap();
        assert_eq!(view.omitted, 0);
        assert_eq!(view.auto_reads, 1);
        assert_eq!(view.reads, 1);
        assert_eq!(view.messages.len(), input.len());
        assert_eq!(view.messages[..3], input[..3]);
        assert!(view.messages[3].get("dogo_ephemeral").is_none());
        assert_eq!(view.messages[4], input[4]);
        let body = view.messages[5]["output"].as_str().unwrap();
        assert!(body.starts_with("HEAD") && body.ends_with("TAIL") && body.contains("记录 5"));
        assert_eq!(body.matches("已省略中段").count(), 1);
        assert!(body.len() <= 768);
        assert_eq!(view.messages[6..8], input[6..8]);
        assert_eq!(
            view.messages[8],
            json!({"role":"user","content":"本轮补充"})
        );
        assert_eq!(input[8]["dogo_steer"], 1);
        assert!(view.tokens <= directive.target_tokens);
        let p = prompt();
        let expected = serde_json::to_vec(&(p.instructions, view.messages, p.definitions)).unwrap();
        assert_eq!(view.tokens, expected.len().div_ceil(BYTES_PER_TOKEN));
    }

    struct Index;
    impl Compression for Index {
        fn summary(&self, input: CompressionInput<'_>) -> String {
            assert_eq!(input.earlier.len(), 2);
            "\n[1] 早期目标".into()
        }
    }

    #[test]
    fn summary_only_receives_omitted_turns_and_stays_out_of_system_instructions() {
        let mut input = vec![
            user("早期目标"),
            json!({"type":"message","role":"assistant","content":"过去".repeat(3000)}),
            user("保留的上一轮"),
        ];
        input.extend(read("x", "上一轮工具"));
        input.push(user("当前问题"));
        input.push(json!({"role":"user","dogo_steer":5,"content":"补充"}));
        let directive = Directive {
            mode: Mode::Summary,
            keep_turns: 1,
            target_tokens: 0,
        };
        let prompt = prompt();
        let plan = Plan::new(Some(Box::new(Index)));
        let view = plan.assemble("remote", &input, &prompt, directive).unwrap();
        assert_eq!(view.omitted, 2);
        assert_eq!(view.messages[0]["role"], "assistant");
        assert!(
            view.messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("[1] 早期目标")
        );
        assert_eq!(view.messages[1..5], input[2..6]);
        assert_eq!(view.messages[5]["content"], "补充");
        assert_eq!(prompt.instructions, "系统指令");
        let restored = plan
            .assemble("remote", &input, &prompt, Directive::default())
            .unwrap();
        assert_eq!(restored.messages[..6], input[..6]);
        assert_eq!(restored.omitted, 0);
    }

    #[test]
    fn summary_respects_the_requested_intact_turns_even_when_the_target_is_tight() {
        let mut input = vec![user("早期记录"), user("上一轮")];
        input.extend(read("old", &"a".repeat(2000)));
        input.push(user("当前问题"));
        input.extend(read("now", &"b".repeat(2000)));
        let view = Plan::new(None)
            .assemble(
                "remote",
                &input,
                &prompt(),
                Directive {
                    mode: Mode::Summary,
                    keep_turns: 1,
                    target_tokens: 1,
                },
            )
            .unwrap();
        assert_eq!(view.omitted, 1);
        assert_eq!(view.reads, 1);
        assert_eq!(view.messages[..5], input[1..6]);
        assert!(
            view.messages[5]["output"]
                .as_str()
                .unwrap()
                .contains("记录 7")
        );
    }

    #[test]
    fn minimal_fallback_preserves_current_question_and_exposes_unsatisfied_limits() {
        let mut input = vec![user(&"旧".repeat(2000)), user("当前问题")];
        let plan = Plan::new(None);
        let first = plan
            .assemble("remote", &input, &prompt(), Directive::default())
            .unwrap();
        let fallback = first.metrics.fallback();
        let reduced = plan
            .assemble("remote", &input, &prompt(), fallback)
            .unwrap();
        assert_eq!(reduced.omitted, 1);
        assert_eq!(reduced.messages.last(), input.last());
        assert!(
            reduced.messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("recall_history")
        );

        let large = "a".repeat(first.metrics.limit * BYTES_PER_TOKEN);
        input.push(json!({"role":"user","dogo_steer":1,"content":large}));
        let protected = plan
            .assemble("remote", &input, &prompt(), fallback)
            .unwrap();
        assert!(protected.metrics.overflow());
        assert_eq!(protected.messages[0]["content"], "当前问题");
        assert_eq!(protected.messages[1]["content"], large);
    }

    #[test]
    fn recovery_never_splits_a_pending_batch_or_discards_tool_status() {
        let mut input = vec![user("原问题"), json!({"type":"reasoning","id":"r"})];
        input.push(json!({"type":"function_call","name":"run_command","call_id":"a"}));
        input.push(json!({"type":"function_call","name":"read_file","call_id":"b"}));
        input.push(user("恢复时出现的问题"));
        let failed = json!({"status":"unknown","error":"x".repeat(4000)});
        input
            .push(json!({"type":"function_call_output","call_id":"b","output":failed.to_string()}));
        let command = json!({"success":true,"exit_code":0,"stdout":"x".repeat(4000)});
        input.push(
            json!({"type":"function_call_output","call_id":"a","output":command.to_string()}),
        );
        let view = Plan::new(None)
            .assemble(
                "remote",
                &input,
                &prompt(),
                Directive {
                    mode: Mode::Summary,
                    keep_turns: 0,
                    target_tokens: 1,
                },
            )
            .unwrap();
        assert_eq!(view.messages[..6], input[..6]);
        assert_eq!(view.messages[6]["call_id"], "a");
        let result: Message =
            serde_json::from_str(view.messages[6]["output"].as_str().unwrap()).unwrap();
        assert_eq!(result["exit_code"], 0);
        assert_eq!(result["truncated"], true);
        assert_eq!(view.reads, 1);
    }
}
