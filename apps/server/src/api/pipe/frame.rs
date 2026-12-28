//! 一条 JSON 一行。读线程只负责分帧和解析，主循环是唯一写者。
use super::super::encoding;
use axum::body::Bytes;
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use std::{
    io::{self, BufRead, Read, Write},
    time::Instant,
};
use tokio::sync::mpsc;

const MIB: usize = 1024 * 1024;
// 协作室允许 16 MiB 正文，另外给路由和控制字段留出空间。
const MAX_FRAME: usize = 17 * MIB;

#[derive(Deserialize)]
pub(super) struct Envelope {
    pub request_id: Option<u64>,
    pub method: String,
    pub path: String,
    pub body: Box<RawValue>,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub background: bool,
}

impl Envelope {
    pub fn route(&self) -> &str {
        self.path.split('?').next().unwrap_or_default()
    }

    pub fn response_limit(&self) -> usize {
        let path = self.route();
        if path.contains("/images/") {
            encoding::IMAGE
        } else if path.starts_with("plugins/collaboration/") || path.ends_with("/markdown") {
            encoding::DOCUMENT
        } else if path.ends_with("/messages")
            || path.ends_with("/runs")
            || path.ends_with("/changes")
        {
            encoding::HISTORY
        } else {
            encoding::DEFAULT
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancel {
    cancel: u64,
}

#[derive(Deserialize)]
struct Header {
    request_id: u64,
}

pub(super) enum Frame {
    Request(Envelope, Instant, usize),
    Cancel(u64),
    Invalid(Option<u64>, &'static str),
}

fn next(reader: &mut impl BufRead) -> io::Result<Option<Frame>> {
    let mut line = Vec::new();
    if reader
        .take((MAX_FRAME + 1) as u64)
        .read_until(b'\n', &mut line)?
        == 0
    {
        return Ok(None);
    }
    if line.len() > MAX_FRAME {
        if !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        }
        return Ok(Some(Frame::Invalid(None, "请求行过大")));
    }
    let start = Instant::now();
    if let Ok(envelope) = serde_json::from_slice(&line) {
        return Ok(Some(Frame::Request(envelope, start, line.len())));
    }
    if let Ok(Cancel { cancel }) = serde_json::from_slice(&line) {
        return Ok(Some(Frame::Cancel(cancel)));
    }
    let id = serde_json::from_slice::<Header>(&line)
        .ok()
        .map(|h| h.request_id);
    Ok(Some(Frame::Invalid(id, "请求格式错误")))
}

pub(super) fn input() -> mpsc::Receiver<io::Result<Frame>> {
    // 独立线程不占 Tokio 工作者。恢复时即使客户端还在等最终回执，也能退出运行时。
    let (tx, rx) = mpsc::channel(2);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        while let Some(frame) = next(&mut stdin).transpose() {
            let failed = frame.is_err();
            if tx.blocking_send(frame).is_err() || failed {
                break;
            }
        }
    });
    rx
}

pub(super) fn error(message: impl ToString) -> Bytes {
    json!({"error":message.to_string()}).to_string().into()
}

pub(super) fn accepted(id: u64) -> io::Result<()> {
    write_frame(
        None,
        format!(r#"{{"request_id":{id},"task_id":{id}}}"#).as_bytes(),
    )
}

pub(super) fn write_frame(id: Option<u64>, data: &[u8]) -> io::Result<()> {
    tokio::task::block_in_place(|| {
        let mut out = io::stdout().lock();
        if let Some(id) = id {
            write!(out, r#"{{"request_id":{id},"response":"#)?;
        }
        out.write_all(data)?;
        out.write_all(if id.is_some() { b"}\n" } else { b"\n" })?;
        out.flush()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_or_oversize_input_does_not_consume_next_frame() {
        let mut data = vec![b'x'; MAX_FRAME + 10];
        data.extend_from_slice(b"\n{\"request_id\":17}\n{\"cancel\":42}\n");
        let mut reader = data.as_slice();
        assert!(matches!(
            next(&mut reader).unwrap(),
            Some(Frame::Invalid(None, _))
        ));
        assert!(matches!(
            next(&mut reader).unwrap(),
            Some(Frame::Invalid(Some(17), _))
        ));
        assert!(matches!(
            next(&mut reader).unwrap(),
            Some(Frame::Cancel(42))
        ));
        assert!(next(&mut reader).unwrap().is_none());
    }
}
