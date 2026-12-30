//! 两种流式协议共用的 SSE 分帧。只扫描新到的字节，长工具参数分片时不重扫行首。
#[derive(Default)]
pub(crate) struct Decoder {
    // 同一缓冲区，前段是当前事件已合并的字段，后段是尚未读完的行。
    data: Vec<u8>,
    line_start: usize,
    started: bool,
    after_cr: bool,
    delivered: bool,
}

impl Decoder {
    /// 只在空行处交付完整事件。连接中断时丢弃最后一个未封口的事件。
    pub(crate) fn next(&mut self, chunk: &mut &[u8]) -> Option<&[u8]> {
        if std::mem::take(&mut self.delivered) {
            self.data.clear();
        }
        while !chunk.is_empty() {
            // CR 自身可以结束一行，跨分片的 CRLF 只算一次。
            if std::mem::take(&mut self.after_cr) && chunk[0] == b'\n' {
                *chunk = &chunk[1..];
                continue;
            }
            let Some(end) = chunk.iter().position(|b| matches!(b, b'\r' | b'\n')) else {
                self.data.extend_from_slice(chunk);
                *chunk = &[];
                return None;
            };
            self.after_cr = chunk[end] == b'\r';
            self.data.extend_from_slice(&chunk[..end]);
            *chunk = &chunk[end + 1..];
            if self.finish_line() {
                self.delivered = true;
                return Some(&self.data);
            }
        }
        None
    }

    fn finish_line(&mut self) -> bool {
        let mut line = &self.data[self.line_start..];
        if !self.started {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
            self.started = true;
        }
        if line.is_empty() {
            self.data.truncate(self.line_start);
            self.line_start = 0;
            // 模型网关有时用空 data 帧保活。
            if self.data.trim_ascii().is_empty() {
                self.data.clear();
                return false;
            }
            self.data.pop(); // 只去掉最后一个字段的换行。
            return true;
        }
        let value = if let Some(value) = line.strip_prefix(b"data:") {
            value.strip_prefix(b" ").unwrap_or(value)
        } else if line == b"data" {
            &[]
        } else {
            self.data.truncate(self.line_start);
            return false;
        };
        let start = self.data.len() - value.len();
        self.data.drain(self.line_start..start);
        self.data.push(b'\n');
        self.line_start = self.data.len();
        false
    }
}

#[cfg(test)]
mod tests {
    use super::Decoder;

    fn events(stream: &[u8], chunk_size: usize) -> Vec<Vec<u8>> {
        let mut decoder = Decoder::default();
        let mut events = vec![];
        for mut chunk in stream.chunks(chunk_size) {
            while let Some(data) = decoder.next(&mut chunk) {
                events.push(data.to_vec());
            }
        }
        events
    }

    #[test]
    fn split_lines_and_utf8_preserve_event_boundaries() {
        let stream = concat!(
            "\u{feff}data: 检查\r\n: keep-alive\r\ndata\r\ndata:  2\r\n\r\n",
            "data:\n\nevent: ignored\n\ndata:3\r\rdata:4\n\ndata: [DONE]\r\n",
        );
        for size in 1..=stream.len() {
            assert_eq!(
                events(stream.as_bytes(), size),
                ["检查\n\n 2".as_bytes(), b"3", b"4"],
                "chunk size {size}"
            );
        }
    }

    #[test]
    fn long_event_split_across_many_packets() {
        let value = "x".repeat(1024 * 1024);
        let stream = format!("data:{value}\n\n");
        assert_eq!(events(stream.as_bytes(), 31), [value.as_bytes()]);
    }
}
