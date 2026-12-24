//! 只在推理尚未产生可见输出时重试瞬时故障。诊断不携带地址、密钥或响应正文。
use std::{error::Error, fmt, io};

#[derive(Debug)]
pub(crate) struct Failure {
    pub retryable: bool,
    cause: String,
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

pub(super) fn classify(error: &dogo_ai::Error) -> Option<Failure> {
    let (retryable, cause) = if let Some(e) = error.downcast_ref::<reqwest::Error>() {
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
            let mut io_kind = None;
            while let Some(reason) = source {
                if let Some(err) = reason.downcast_ref::<io::Error>() {
                    io_kind = Some(err.kind());
                }
                source = reason.source();
            }
            let stage = if e.is_connect() {
                "建立连接"
            } else if e.is_request() {
                "发送请求或等待响应头"
            } else if e.is_body() || e.is_decode() {
                "读取响应"
            } else {
                return None;
            };
            let transient = e.is_connect()
                || e.is_request()
                || e.is_body()
                || matches!(
                    io_kind,
                    Some(
                        io::ErrorKind::ConnectionReset
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::TimedOut
                    )
                );
            let reason = io_kind.map(|k| k.to_string()).unwrap_or_else(|| {
                if e.is_decode() {
                    "响应解码失败"
                } else {
                    "传输中断"
                }
                .to_owned()
            });
            (transient, format!("{stage}时{reason}"))
        }
    } else if matches!(
        error.to_string().as_str(),
        "模型连接中断，未收到完整结束标记" | "模型响应中断，未收到 response.completed"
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
