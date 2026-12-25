//! 只在推理尚未产生可见输出时重试瞬时故障。诊断不携带地址、密钥或响应正文。
use std::{error::Error, fmt, io};

#[derive(Debug)]
pub(crate) struct Failure {
    pub retryable: bool,
    pub(super) cause: String,
    pub retries: usize,
    pub partial: bool,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "模型请求失败（{}）", self.cause)?;
        if self.retries > 0 {
            write!(f, "，已重试 {} 次", self.retries)?;
        }
        if self.partial {
            write!(f, "，已收到部分正文，未自动重发")?;
        }
        Ok(())
    }
}
impl Error for Failure {}

// 保留定位信息，不能直接记录 serde 的报错文本，它可能引用原始值。
fn json_reason(e: &serde_json::Error) -> String {
    let reason = match e.classify() {
        serde_json::error::Category::Eof => "JSON 提前结束",
        serde_json::error::Category::Syntax => "JSON 语法错误",
        serde_json::error::Category::Data => "JSON 字段类型不匹配",
        serde_json::error::Category::Io => "JSON 读取错误",
    };
    format!(
        "响应解码失败，{reason}（行 {}，列 {}）",
        e.line(),
        e.column()
    )
}

pub(super) fn classify(error: &dogo_ai::Error, trace: &dogo_ai::http::Exchange) -> Option<Failure> {
    let (retryable, cause) = if let Some(e) = error.downcast_ref::<dogo_ai::http::ModelTimeout>() {
        (true, e.to_string())
    } else if trace.has_response()
        && let Some(e) = error.downcast_ref::<serde_json::Error>()
    {
        (true, json_reason(e))
    } else if trace.has_response()
        && let Some(e) = error.downcast_ref::<std::str::Utf8Error>()
    {
        (
            true,
            format!("响应解码失败，UTF-8 无效（偏移 {}）", e.valid_up_to()),
        )
    } else if let Some(e) = error.downcast_ref::<reqwest::Error>() {
        if let Some(status) = e.status() {
            (
                matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504),
                format!("HTTP {status}"),
            )
        } else if e.is_timeout() {
            (
                true,
                if e.is_connect() {
                    "连接超时"
                } else {
                    "请求超时"
                }
                .into(),
            )
        } else {
            let mut source = e.source();
            let mut reason = None;
            while let Some(err) = source {
                if let Some(io) = err.downcast_ref::<io::Error>() {
                    reason = Some(io.kind().to_string());
                } else if let Some(json) = err.downcast_ref::<serde_json::Error>() {
                    reason = Some(json_reason(json));
                }
                source = err.source();
            }
            let (stage, retryable) = if e.is_connect() {
                ("建立连接", true)
            } else if e.is_request() {
                ("发送请求或等待响应头", true)
            } else if e.is_body() {
                ("读取响应", true)
            } else if e.is_decode() {
                ("读取响应", trace.has_response())
            } else {
                return None;
            };
            // reqwest 也将 HTTP 数据帧读取失败标为 Decode，和已读到的 SSE 事件解析失败区分。
            let reason = reason
                .as_deref()
                .unwrap_or(if e.is_decode() && trace.is_streaming() {
                    "响应解码失败（读取 HTTP 数据帧中断）"
                } else if e.is_decode() {
                    "响应解码失败"
                } else {
                    "传输中断"
                });
            (retryable, format!("{stage}时{reason}"))
        }
    } else if matches!(
        error.to_string().as_str(),
        "模型连接中断，未收到完整结束标记"
            | "模型响应中断，未收到 response.completed"
            | "模型响应缺少完成事件"
    ) {
        (true, "流式连接提前结束".into())
    } else {
        return None;
    };
    Some(Failure {
        retryable,
        cause,
        retries: 0,
        partial: false,
    })
}
