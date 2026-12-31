use crate::Message;
use serde_json::{Value, json};

/// 计算实际 JSON 线长，无需为计量再分配一整份请求（可能含图片或超长日志）。
pub fn encoded_len<T: serde::Serialize + ?Sized>(value: &T) -> serde_json::Result<usize> {
    #[derive(Default)]
    struct Counter(usize);

    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Counter::default();
    serde_json::to_writer(&mut size, value)?;
    Ok(size.0)
}

/// 每百万输入与输出 Token 的价格。供应商配置和密钥不进入协议层。
#[derive(Debug, Clone, Copy, Default)]
pub struct Pricing {
    pub input: f64,
    pub output: f64,
}

struct TokenCounts {
    input: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
    cached: Option<u64>,
}

impl TokenCounts {
    fn read(usage: &Value) -> Self {
        let input = usage["input_tokens"]
            .as_u64()
            .or(usage["prompt_tokens"].as_u64());
        let output = usage["output_tokens"]
            .as_u64()
            .or(usage["completion_tokens"].as_u64());
        let total = usage["total_tokens"]
            .as_u64()
            .or_else(|| input.zip(output).map(|(a, b)| a.saturating_add(b)));
        let cached = usage["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .or(usage["prompt_tokens_details"]["cached_tokens"].as_u64());
        Self {
            input,
            output,
            total,
            cached,
        }
    }
}

/// 按模型返回顺序保留完整输出项。usage 保存原始用量，未报告时允许估计。
#[derive(Debug)]
pub struct Completion {
    pub items: Vec<Message>,
    pub model: String,
    pub retries: usize,
    pub usage: Value,
    /// 协议适配时舍弃了其他候选、拒答或非文本内容。仅供严格读取时判断，不随消息回放。
    pub(crate) omitted_output: bool,
}

impl Completion {
    pub fn new(items: Vec<Message>, usage: &Value) -> Self {
        Self {
            items,
            model: String::new(),
            retries: 0,
            usage: usage.clone(),
            omitted_output: false,
        }
    }

    /// 协议适配时丢弃了候选或不支持的内容时，不允许根据剩余部分单独派单。
    pub fn output_complete(&self) -> bool {
        !self.omitted_output
    }

    /// 严格读取一个助手回复。允许分段文本和独立推理项，不能从混合输出中挑选文本。
    pub fn single_text(&self) -> Option<String> {
        let mut messages = self.items.iter().filter(|item| item["type"] != "reasoning");
        let message = messages.next()?;
        if self.omitted_output
            || messages.next().is_some()
            || !message["refusal"].is_null()
            || message["content"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["type"] != "output_text" || !part["text"].is_string())
            })
        {
            return None;
        }
        crate::assistant_text(message)
    }

    /// 失败请求不按输入字节估算，也不保留输出或用量中的任意附加字段。
    #[cfg(feature = "http")]
    pub(crate) fn reported_usage(usage: &Value) -> Option<Self> {
        let TokenCounts {
            input,
            output,
            total,
            cached,
        } = TokenCounts::read(usage);
        let total = total?;
        Some(Self::new(
            Vec::new(),
            &json!({
                "input_tokens":input, "output_tokens":output, "total_tokens":total,
                "input_tokens_details":{"cached_tokens":cached}
            }),
        ))
    }

    /// 上游实际报告的输入量（含缓存命中）。不能从总量或按字节估算的用量倒推。
    pub fn reported_input_tokens(&self) -> Option<u64> {
        TokenCounts::read(&self.usage).input.filter(|n| *n > 0)
    }

    pub fn meter(&self, input_bytes: usize, prices: Option<Pricing>) -> Value {
        let TokenCounts {
            input,
            output,
            total,
            cached,
        } = TokenCounts::read(&self.usage);
        // 有精确用量时无需再序列化整份模型输出。
        let tokens = total.unwrap_or_else(|| {
            let output_bytes = encoded_len(&self.items).unwrap_or_default();
            input_bytes.saturating_add(output_bytes).div_ceil(3) as u64
        });
        let price = input.zip(output).and_then(|(a, b)| {
            prices
                .filter(|p| p.input > 0.0 || p.output > 0.0)
                .map(|p| (a as f64 * p.input + b as f64 * p.output) / 1_000_000.0)
        });
        json!({"input":input,"output":output,"total":total,"estimated":total.is_none(),
            "tokens":tokens,"usd":price,"model":self.model,"retries":self.retries,
            "cached":cached})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_count_matches_encoded_unicode_control_characters_and_attachment() {
        let input = serde_json::json!([{"content": ["\n\t\u{0000}\"中文😀", {"image": "A".repeat(512 * 1024)}]}, 0.0375, null, true]);
        assert_eq!(
            encoded_len(&input).unwrap(),
            serde_json::to_vec(&input).unwrap().len()
        );
    }

    #[test]
    fn calibration_never_uses_cached_output_or_estimated_totals() {
        let input = |usage| Completion::new(vec![], &usage).reported_input_tokens();
        assert_eq!(
            input(json!({"input_tokens":75,"input_tokens_details":{"cached_tokens":42}})),
            Some(75)
        );
        assert_eq!(
            input(json!({"prompt_tokens":34, "completion_tokens":56})),
            Some(34)
        );
        for usage in [
            json!(null),
            json!({"total_tokens":50}),
            json!({"input_tokens":0}),
            json!({"output_tokens":7}),
            json!({"input_tokens":-10}),
        ] {
            assert_eq!(input(usage), None);
        }
    }

    #[test]
    fn normalizes_reported_usage_and_only_estimates_missing_totals() {
        let prices = Some(Pricing {
            input: 2.0,
            output: 8.0,
        });
        for usage in [
            json!({"prompt_tokens":10, "completion_tokens":5, "prompt_tokens_details":{"cached_tokens":3}}),
            json!({"input_tokens":10, "output_tokens":5, "input_tokens_details":{"cached_tokens":3}}),
        ] {
            let data = Completion::new(vec![], &usage).meter(1000, prices);
            assert_eq!(data["tokens"], 15);
            assert_eq!(data["cached"], 3);
            assert_eq!(data["estimated"], false);
            assert_eq!(data["usd"], 0.00006);
        }
        let data = Completion::new(vec![], &json!({"total_tokens":20})).meter(1000, prices);
        assert_eq!(data["tokens"], 20);
        assert!(data["usd"].is_null());
        let data = Completion::new(vec![], &Value::Null).meter(8, prices);
        assert_eq!(data["tokens"], 4);
        assert_eq!(data["estimated"], true);
        assert!(data["usd"].is_null());
    }
}
