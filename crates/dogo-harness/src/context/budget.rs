//! 只提供数值观测和拒窗信号。是否整理、何时整理由本轮调度者决定。
use crate::model::ModelRef;
use dogo_ai::Message;
use serde::{Deserialize, Serialize};

pub(super) const BYTES_PER_TOKEN: usize = 3;

/// Responses 的加密推理字段需要随历史回传，但密文长度并不表示模型读取了等长的文本。
/// 只扣除推理项这个字段的值，保留结构、推理摘要、工具参数和普通文本的开销。
pub(super) fn opaque_bytes(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .filter_map(|item| item["encrypted_content"].as_str())
        .map(str::len)
        .sum()
}

/// 同一执行上下文、同一模型最近一次成功请求的可计量字节数和真实输入量。
/// 不保存消息，也不采用其他 Agent、调度请求、总用量或失败请求的统计。
pub(super) struct Calibration {
    pub model: String,
    pub bytes: usize,
    pub input: usize,
}

/// 把同一条估算曲线用于预检和反推压缩预算，避免整理完再按另一套口径拒绝。
#[derive(Clone, Copy)]
pub(super) struct Estimate<'a>(pub Option<&'a Calibration>);

impl Estimate<'_> {
    pub fn tokens(self, bytes: usize) -> usize {
        let Some(base) = self.0 else {
            return bytes.div_ceil(BYTES_PER_TOKEN);
        };
        if bytes >= base.bytes {
            // 新增回执的内容密度可能不同，只沿用已测过的部分，新增内容单独估算。
            base.input
                .saturating_add((bytes - base.bytes).div_ceil(BYTES_PER_TOKEN))
        } else {
            // 历史被裁短时按剩余占比换算，避免直接减去一大段旧字节得到零或负数。
            (bytes as u128 * base.input as u128).div_ceil(base.bytes as u128) as usize
        }
    }

    pub fn budget(self, tokens: usize) -> usize {
        let Some(base) = self.0 else {
            return tokens.saturating_mul(BYTES_PER_TOKEN);
        };
        if tokens >= base.input {
            base.bytes
                .saturating_add((tokens - base.input).saturating_mul(BYTES_PER_TOKEN))
        } else {
            (tokens as u128 * base.bytes as u128 / base.input as u128) as usize
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    #[default]
    Keep,
    Tools,
    Summary,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Directive {
    pub mode: Mode,
    /// Summary 保留的历史轮数，长回执仍生成预览。当前问题与补充始终保留。
    pub keep_turns: usize,
    /// 整次请求的目标输入长度。零表示使用该模型的可用容量。
    pub target_tokens: usize,
}

/// 调度端只收到此结构，不能借容量观测查看消息、工具参数、摘要或错误原文。
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Metrics {
    pub tokens: usize,
    pub growth: usize,
    pub limit: usize,
    pub turns: usize,
    pub reads: usize,
}

impl Metrics {
    pub fn overflow(self) -> bool {
        self.limit > 0 && self.tokens >= self.limit
    }

    /// 只在调度无法处理越界或模型已拒窗时由调用方显式采用。
    pub fn fallback(self) -> Directive {
        Directive {
            mode: Mode::Summary,
            keep_turns: 0,
            target_tokens: (self.tokens.min(self.limit) / 2).max(1),
        }
    }
}

/// 部署给出的模型容量扣除预留输出空间。实际协议拒窗仍需单独处理。
pub(crate) fn input_limit(model: &str) -> usize {
    let variable = if matches!(ModelRef::parse(model), ModelRef::Omlx(_)) {
        "DOGO_OMLX_CONTEXT_TOKENS"
    } else {
        "DOGO_REMOTE_CONTEXT_TOKENS"
    };
    let capacity = std::env::var(variable)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| (4096..=4_000_000).contains(n))
        .unwrap_or(256_000);
    capacity - (capacity / 8).min(16_384)
}

/// 图片在应用附件前按最多四张估算，不按 base64 字节计费。
pub(super) fn image_tokens(messages: &[Message]) -> usize {
    let count = messages
        .iter()
        .filter_map(|m| m["dogo_images"].as_array())
        .map(Vec::len)
        .sum::<usize>();
    count.min(4) * 4096
}

/// 只判断输入容量错误。网络故障和输出 length 截断不能触发重发。
pub(crate) fn is_context_error(error: &dogo_ai::Error) -> bool {
    dogo_ai::context_rejected(&error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_budget_and_estimate_agree_for_growth_and_shrinkage() {
        // 成功请求的线长约 708 KB，密文占 533 KB，真实输入 40821。
        let base = Calibration {
            model: "fixture".into(),
            bytes: 707_989 - 532_960,
            input: 40_821,
        };
        let estimate = Estimate(Some(&base));
        assert_eq!(estimate.tokens(base.bytes), 40_821);
        assert_eq!(estimate.tokens(731_937 - 554_820), 41_517);
        for n in [0, 1, 12_000, 40_820, 40_821, 40_822, 119_808, 239_615] {
            let room = estimate.budget(n);
            assert!(estimate.tokens(room) <= n);
            assert!(estimate.tokens(room + 1) > n);
        }
        assert_eq!(Estimate(None).tokens(10), 4);
        assert_eq!(Estimate(None).budget(4), 12);
    }

    #[test]
    fn classify_input_rejections_without_retrying_output_or_transport_errors() {
        for reason in [
            "CONTEXT_LENGTH_EXCEEDED",
            "This model's maximum context length is 8000 tokens",
            "oMLX memory guard aborted this request mid-prefill",
        ] {
            assert!(is_context_error(&reason.into()));
        }
        assert!(!is_context_error(
            &dogo_ai::IncompleteReply::Truncated.into()
        ));
        assert!(!is_context_error(
            &"oMLX 首次响应超时，可能正在排队或重算长上下文。".into()
        ));
        assert!(!is_context_error(&"HTTP 400".into()));
    }

    #[test]
    fn unknown_or_unsafe_policies_do_not_switch_to_lossy_modes() {
        assert_eq!(
            serde_json::from_str::<Directive>("{}").unwrap(),
            Directive::default()
        );
        assert!(serde_json::from_str::<Directive>(r#"{"mode":"drop"}"#).is_err());
        assert!(
            serde_json::from_str::<Directive>(r#"{"mode":"summary","keep_turns":-1}"#).is_err()
        );
        assert!(
            serde_json::from_str::<Directive>(r#"{"mode":"summary","instructions":"arbitrary"}"#)
                .is_err()
        );
    }
}
