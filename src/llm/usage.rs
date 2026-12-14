use crate::conversation::Message;
use serde_json::{Value, json};

/// All providers return the same ordered output items and the usage they actually reported.
pub(crate) struct Completion {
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

    pub fn meter(&self, input_bytes: usize, provider: Option<&crate::config::Provider>) -> Value {
        let input = self.usage["input_tokens"]
            .as_u64()
            .or(self.usage["prompt_tokens"].as_u64());
        let output = self.usage["output_tokens"]
            .as_u64()
            .or(self.usage["completion_tokens"].as_u64());
        let total = self.usage["total_tokens"]
            .as_u64()
            .or_else(|| input.zip(output).map(|(a, b)| a.saturating_add(b)));
        let estimate =
            (input_bytes + serde_json::to_vec(&self.items).map_or(0, |d| d.len())).div_ceil(3);
        let price = input.zip(output).and_then(|(a, b)| {
            provider
                .filter(|p| p.input_price > 0.0 || p.output_price > 0.0)
                .map(|p| (a as f64 * p.input_price + b as f64 * p.output_price) / 1_000_000.0)
        });
        json!({"input":input,"output":output,"total":total,"estimated":total.is_none(),
            "tokens":total.unwrap_or(estimate as u64),"usd":price,"model":self.model,"retries":self.retries,
            "cached":self.usage["input_tokens_details"]["cached_tokens"].as_u64().or(self.usage["prompt_tokens_details"]["cached_tokens"].as_u64())})
    }
}
