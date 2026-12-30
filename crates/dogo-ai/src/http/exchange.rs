//! 每次 HTTP 尝试独享一个时钟。连接上限由 Client 控制，响应头和心跳不能延长首个模型增量的等待。
use super::Protocol;
use reqwest::{RequestBuilder, Response};
use serde_json::{Value, json};
use std::{fmt, future::Future, time::Duration};
use tokio::time::{Instant, timeout_at};

#[derive(Debug)]
pub struct ModelTimeout {
    idle: bool,
    seconds: u64,
}

impl fmt::Display for ModelTimeout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.idle {
            write!(
                f,
                "流式输出空闲超时（连续 {} 秒无新模型内容）",
                self.seconds
            )
        } else {
            write!(f, "首次响应超时（{} 秒内未收到模型内容）", self.seconds)
        }
    }
}
impl std::error::Error for ModelTimeout {}

/// 仅保存时序和协议元数据，禁止缓存响应正文、地址或请求头。
#[derive(Default)]
pub struct Exchange {
    protocol: Option<Protocol>,
    start: Option<Instant>,
    headers: Option<Instant>,
    first: Option<Instant>,
    last: Option<Instant>,
    status: Option<u16>,
    pub(crate) streaming: bool,
    bytes: usize,
    last_read: Option<Instant>,
}

impl Exchange {
    pub(crate) fn start(&mut self, protocol: Protocol) {
        *self = Self {
            protocol: Some(protocol),
            start: Some(Instant::now()),
            ..Self::default()
        };
    }

    pub(crate) async fn open(
        &mut self,
        protocol: Protocol,
        request: RequestBuilder,
    ) -> crate::Result<Response> {
        self.start(protocol);
        let response = self.wait(request.send()).await?;
        self.headers = Some(Instant::now());
        self.status = Some(response.status().as_u16());
        self.streaming = response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"));
        // 拒窗代码通常在 400 的 JSON 中。只保留固定分类，服务端回显的输入不能进入错误日志。
        if matches!(response.status().as_u16(), 400 | 413 | 422) {
            let error = response.error_for_status_ref().unwrap_err();
            let mut response = response;
            let mut bytes = Vec::new();
            const MAX: usize = 16 * 1024;
            while bytes.len() < MAX {
                let Ok(Some(chunk)) = self.wait(response.chunk()).await else {
                    break;
                };
                bytes.extend_from_slice(&chunk[..chunk.len().min(MAX - bytes.len())]);
            }
            if let Ok(doc) = serde_json::from_slice::<Value>(&bytes) {
                crate::check_context_error(doc.get("error").unwrap_or(&doc))?;
                crate::check_context_error(&doc["detail"])?;
            } else if crate::context_rejected(&String::from_utf8_lossy(&bytes)) {
                return Err("context_length_exceeded".into());
            }
            return Err(error.into());
        }
        Ok(response.error_for_status()?)
    }

    // 最后读取时间和有效输出时间分开记，排障时可以分辨有心跳和完全断流。
    pub(crate) fn received(&mut self, bytes: usize) {
        self.bytes += bytes;
        self.last_read = Some(Instant::now());
    }

    /// 仅正文、推理或工具的实际进展可以续期，无总时长上限。
    pub(crate) fn progress(&mut self) {
        let now = Instant::now();
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    pub(crate) async fn wait<T>(
        &self,
        op: impl Future<Output = reqwest::Result<T>>,
    ) -> crate::Result<T> {
        let local = self.protocol == Some(Protocol::Omlx);
        let idle = self.last.is_some();
        let seconds = match (local, idle) {
            (true, false) => 1800,
            (true, true) | (false, false) => 180,
            (false, true) => 120,
        };
        let until =
            self.last.or(self.start).expect("已开始模型请求") + Duration::from_secs(seconds);
        // 即使心跳一直可读，也要检查绝对截止时间。
        let result = if Instant::now() < until {
            timeout_at(until, op).await.ok()
        } else {
            None
        };
        match result {
            None if local && idle => {
                Err("oMLX 输出中断：连续 180 秒未收到新的模型内容，请检查本地服务。".into())
            }
            None if local => {
                Err("oMLX 首次响应超时（30 分钟），可能正在排队或重算长上下文。".into())
            }
            None => Err(ModelTimeout { idle, seconds }.into()),
            Some(Err(e)) if local && !e.is_connect() => {
                let cause = std::error::Error::source(&e)
                    .map(|v| format!("（{v}）"))
                    .unwrap_or_default();
                Err(format!("oMLX 响应读取失败：{e}{cause}").into())
            }
            Some(result) => Ok(result?),
        }
    }

    /// 只有已收到推理响应头时，解码错误才属于模型回包。授权刷新等请求不能借此重放。
    pub fn has_response(&self) -> bool {
        self.headers.is_some()
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming
    }

    pub fn diagnostics(&self) -> Value {
        let Some(start) = self.start else {
            return Value::Null;
        };
        let elapsed = |at: Instant| at.duration_since(start).as_millis() as u64;
        json!({
            "protocol": match self.protocol {
                Some(Protocol::Responses) => "responses",
                Some(Protocol::ChatCompletions) => "chat/completions",
                _ => "omlx",
            },
            "http_status": self.status,
            "headers_ms": self.headers.map(elapsed),
            "first_content_ms": self.first.map(elapsed),
            "idle_ms": self.last.map(|last| last.elapsed().as_millis() as u64),
            "streaming": self.headers.map(|_| self.streaming),
            "stream_bytes": self.bytes,
            "last_read_ms": self.last_read.map(elapsed),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn delay(seconds: u64) -> reqwest::Result<()> {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn heartbeats_do_not_extend_deadlines_and_real_content_does() {
        for protocol in [Protocol::Responses, Protocol::ChatCompletions] {
            let mut trace = Exchange::default();
            trace.start(protocol);
            trace.wait(delay(100)).await.unwrap();
            let error = trace.wait(delay(81)).await.unwrap_err();
            assert!(error.is::<ModelTimeout>() && error.to_string().contains("首次响应"));
            trace.start(protocol);
            for _ in 0..8 {
                trace.wait(delay(100)).await.unwrap();
                trace.progress();
            }
            trace.wait(delay(110)).await.unwrap();
            let error = trace.wait(delay(11)).await.unwrap_err();
            assert!(error.is::<ModelTimeout>() && error.to_string().contains("空闲超时"));
            assert!(trace.wait(async { Ok(()) }).await.is_err());
        }
    }
}
