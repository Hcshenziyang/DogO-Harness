use crate::Message;
use serde_json::{Value, json};

/// 每百万输入与输出 Token 的价格。供应商记录、密钥和预算不进入协议层。
#[derive(Debug, Clone, Copy, Default)]
pub struct Pricing {
    pub input: f64,
    pub output: f64,
}

/// 按模型返回顺序保留完整输出项。usage 保存原始用量，未报告时允许估计。
#[derive(Debug)]
pub struct Completion {
    pub items: Vec<Message>,
    pub model: String,
    pub retries: usize,
    pub usage: Value,
}

impl Completion {
    pub fn new(items: Vec<Message>, usage: &Value) -> Self {
        Self {
            items,
            model: String::new(),
            retries: 0,
            usage: usage.clone(),
        }
    }

    pub fn meter(&self, input_bytes: usize, prices: Option<Pricing>) -> Value {
        let input = self.usage["input_tokens"]
            .as_u64()
            .or(self.usage["prompt_tokens"].as_u64());
        let output = self.usage["output_tokens"]
            .as_u64()
            .or(self.usage["completion_tokens"].as_u64());
        let total = self.usage["total_tokens"]
            .as_u64()
            .or_else(|| input.zip(output).map(|(a, b)| a.saturating_add(b)));
        // 有精确用量时无需再序列化整份模型输出。
        let tokens = total.unwrap_or_else(|| {
            let output_bytes = serde_json::to_vec(&self.items).map_or(0, |data| data.len());
            input_bytes.saturating_add(output_bytes).div_ceil(3) as u64
        });
        let price = input.zip(output).and_then(|(a, b)| {
            prices
                .filter(|p| p.input > 0.0 || p.output > 0.0)
                .map(|p| (a as f64 * p.input + b as f64 * p.output) / 1_000_000.0)
        });
        json!({"input":input,"output":output,"total":total,"estimated":total.is_none(),
            "tokens":tokens,"usd":price,"model":self.model,"retries":self.retries,
            "cached":self.usage["input_tokens_details"]["cached_tokens"].as_u64().or(self.usage["prompt_tokens_details"]["cached_tokens"].as_u64())})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
