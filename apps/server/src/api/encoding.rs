//! 大响应在序列化阶段就限制容量，避免先构造一整份超限 JSON 再被管道拒绝。
use super::{ApiError, api_error};
use axum::{
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use std::{
    io,
    time::{Duration, Instant},
};

pub(super) type Result = std::result::Result<Response, ApiError>;
const MIB: usize = 1024 * 1024;
pub(super) const DEFAULT: usize = 4 * MIB;
pub(super) const IMAGE: usize = 2 * MIB; // 768 KiB 分片的 Base64 和 JSON 开销
pub(super) const HISTORY: usize = 16 * MIB;
pub(super) const DOCUMENT: usize = 24 * MIB;

#[derive(Clone)]
pub(super) struct Timing(pub Duration);

struct Buffer {
    data: Vec<u8>,
    limit: usize,
}

impl io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.data.len() {
            return Err(io::Error::other("响应过大"));
        }
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn json(value: &impl Serialize, limit: usize) -> Result {
    let started = Instant::now();
    let mut buffer = Buffer {
        data: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut buffer, value).map_err(|_| {
        api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "响应过大或编码失败，请缩小查询范围或分批加载",
        )
    })?;
    let mut response = ([(CONTENT_TYPE, "application/json")], buffer.data).into_response();
    response.extensions_mut().insert(Timing(started.elapsed()));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_includes_utf8_and_json_escaping() {
        let text = "图\n";
        let size = serde_json::to_vec(text).unwrap().len();
        assert!(json(&text, size).is_ok());
        assert_eq!(
            json(&text, size - 1).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
}
