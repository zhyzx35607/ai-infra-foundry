use serde::Serialize;
use std::collections::BTreeMap;

const HEADER: usize = 5;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_message_bytes: u32,
    pub max_cumulative_bytes: u64,
    pub max_compression_ratio: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_message_bytes: 16 * 1024 * 1024,
            max_cumulative_bytes: 1 << 30,
            max_compression_ratio: 100.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub category: String,
    pub stream_offset: u64,
    pub message_index: u64,
    pub declared_length: Option<u32>,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub message_index: u64,
    pub stream_offset: u64,
    pub compressed: bool,
    pub declared_length: u32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub stream_id: String,
    pub bytes_seen: u64,
    pub message_count: u64,
    pub diagnostics: Vec<Diagnostic>,
    pub messages: Vec<Message>,
    pub retained_peak: usize,
}

struct Pending {
    offset: u64,
    index: u64,
    flag: u8,
    length: u32,
    remaining: u32,
}

pub struct Parser {
    id: String,
    limits: Limits,
    offset: u64,
    header: [u8; HEADER],
    header_len: usize,
    pending: Option<Pending>,
    messages: Vec<Message>,
    diagnostics: Vec<Diagnostic>,
    retained_peak: usize,
    stopped: bool,
    uncompressed_sizes: BTreeMap<u64, u32>,
}

impl Parser {
    pub fn new(stream_id: impl Into<String>, limits: Limits) -> Self {
        Self {
            id: stream_id.into(),
            limits,
            offset: 0,
            header: [0; HEADER],
            header_len: 0,
            pending: None,
            messages: vec![],
            diagnostics: vec![],
            retained_peak: 0,
            stopped: false,
            uncompressed_sizes: BTreeMap::new(),
        }
    }
    /// Attach capture-side size metadata. The size is never derived by decompressing payloads.
    pub fn set_uncompressed_size(&mut self, message_index: u64, size: u32) {
        self.uncompressed_sizes.insert(message_index, size);
        if let Some(message) = self
            .messages
            .iter_mut()
            .find(|m| m.message_index == message_index)
        {
            if message.compressed
                && message.declared_length > 0
                && self.limits.max_compression_ratio.is_finite()
            {
                let ratio = size as f64 / message.declared_length as f64;
                if ratio > self.limits.max_compression_ratio {
                    message.status = "compression_ratio_exceeded".into();
                    self.diagnostics.push(Diagnostic {
                        category: "compression_ratio_exceeded".into(),
                        stream_offset: message.stream_offset,
                        message_index,
                        declared_length: Some(message.declared_length),
                        detail: format!(
                            "capture metadata implies expansion ratio {ratio:.6}, limit is {}",
                            self.limits.max_compression_ratio
                        ),
                    });
                }
            }
        }
    }
    pub fn feed(&mut self, mut data: &[u8]) {
        while !data.is_empty() && !self.stopped {
            if self.offset >= self.limits.max_cumulative_bytes {
                self.error(
                    "cumulative_limit_exceeded",
                    None,
                    "configured cumulative byte budget reached",
                );
                self.stopped = true;
                break;
            }
            let take =
                ((self.limits.max_cumulative_bytes - self.offset).min(data.len() as u64)) as usize;
            let mut input = &data[..take];
            while !input.is_empty() && !self.stopped {
                if let Some(p) = self.pending.as_mut() {
                    let n = (p.remaining as usize).min(input.len());
                    p.remaining -= n as u32;
                    self.offset += n as u64;
                    input = &input[n..];
                    if p.remaining == 0 {
                        let p = self.pending.take().unwrap();
                        self.messages.push(Message {
                            message_index: p.index,
                            stream_offset: p.offset,
                            compressed: p.flag == 1,
                            declared_length: p.length,
                            status: "complete".into(),
                        });
                        self.check_ratio(p.index);
                    }
                    continue;
                }
                let n = (HEADER - self.header_len).min(input.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&input[..n]);
                self.header_len += n;
                self.offset += n as u64;
                input = &input[n..];
                self.retained_peak = self.retained_peak.max(self.header_len);
                if self.header_len == HEADER {
                    let start = self.offset - HEADER as u64;
                    let flag = self.header[0];
                    let len = u32::from_be_bytes(self.header[1..5].try_into().unwrap());
                    let index = self.messages.len() as u64;
                    self.header_len = 0;
                    if flag > 1 {
                        self.error_at(
                            "invalid_compression_flag",
                            start,
                            index,
                            Some(len),
                            format!("flag {flag} is not 0 or 1"),
                        );
                        self.messages.push(Message {
                            message_index: index,
                            stream_offset: start,
                            compressed: false,
                            declared_length: len,
                            status: "invalid_compression_flag".into(),
                        });
                        self.stopped = true;
                    } else if len > self.limits.max_message_bytes {
                        self.error_at(
                            "message_too_large",
                            start,
                            index,
                            Some(len),
                            format!("declared length exceeds {}", self.limits.max_message_bytes),
                        );
                        self.messages.push(Message {
                            message_index: index,
                            stream_offset: start,
                            compressed: flag == 1,
                            declared_length: len,
                            status: "message_too_large".into(),
                        });
                        self.stopped = true;
                    } else if len == 0 {
                        self.messages.push(Message {
                            message_index: index,
                            stream_offset: start,
                            compressed: flag == 1,
                            declared_length: 0,
                            status: "complete".into(),
                        });
                    } else {
                        self.pending = Some(Pending {
                            offset: start,
                            index,
                            flag,
                            length: len,
                            remaining: len,
                        });
                    }
                }
            }
            data = &data[take..];
            if take == 0 {
                break;
            }
        }
        self.retained_peak = self.retained_peak.max(self.header_len);
    }
    fn error(&mut self, category: &str, len: Option<u32>, detail: &str) {
        self.error_at(
            category,
            self.offset,
            self.messages.len() as u64,
            len,
            detail.into(),
        );
    }
    fn error_at(
        &mut self,
        category: &str,
        offset: u64,
        index: u64,
        len: Option<u32>,
        detail: String,
    ) {
        self.diagnostics.push(Diagnostic {
            category: category.into(),
            stream_offset: offset,
            message_index: index,
            declared_length: len,
            detail,
        });
    }
    fn check_ratio(&mut self, index: u64) {
        let Some(size) = self.uncompressed_sizes.get(&index).copied() else {
            return;
        };
        let Some(message) = self.messages.iter_mut().find(|m| m.message_index == index) else {
            return;
        };
        if !message.compressed
            || message.declared_length == 0
            || !self.limits.max_compression_ratio.is_finite()
        {
            return;
        }
        let ratio = size as f64 / message.declared_length as f64;
        if ratio > self.limits.max_compression_ratio {
            message.status = "compression_ratio_exceeded".into();
            self.diagnostics.push(Diagnostic {
                category: "compression_ratio_exceeded".into(),
                stream_offset: message.stream_offset,
                message_index: index,
                declared_length: Some(message.declared_length),
                detail: format!(
                    "capture metadata implies expansion ratio {ratio:.6}, limit is {}",
                    self.limits.max_compression_ratio
                ),
            });
        }
    }
    pub fn finish(mut self) -> Summary {
        if let Some(p) = self.pending.take() {
            self.error_at(
                "truncated_payload",
                self.offset,
                p.index,
                Some(p.length),
                format!(
                    "received {} of {} payload bytes",
                    p.length - p.remaining,
                    p.length
                ),
            );
            self.messages.push(Message {
                message_index: p.index,
                stream_offset: p.offset,
                compressed: p.flag == 1,
                declared_length: p.length,
                status: "truncated_payload".into(),
            });
        }
        if self.header_len > 0 {
            self.error_at(
                "truncated_header",
                self.offset - self.header_len as u64,
                self.messages.len() as u64,
                None,
                format!("received {} of {HEADER} header bytes", self.header_len),
            );
        }
        Summary {
            stream_id: self.id,
            bytes_seen: self.offset,
            message_count: self.messages.len() as u64,
            diagnostics: self.diagnostics,
            messages: self.messages,
            retained_peak: self.retained_peak,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_stream_and_hazards_are_bounded_and_classified() {
        let mut p = Parser::new(
            "s",
            Limits {
                max_message_bytes: 8,
                max_cumulative_bytes: 128,
                max_compression_ratio: 1.0,
            },
        );
        p.feed(&[0, 0]);
        p.feed(&[0, 0, 3]);
        p.feed(b"a");
        p.feed(b"bc");
        p.feed(&[1, 0, 0, 0, 4]);
        p.feed(b"xyzz");
        p.set_uncompressed_size(1, 64);
        p.feed(&[0, 0, 0, 0, 0]);
        let s = p.finish();
        assert_eq!(s.messages.len(), 3);
        assert_eq!(s.messages[0].stream_offset, 0);
        assert_eq!(s.messages[1].status, "compression_ratio_exceeded");
        assert_eq!(s.messages[2].declared_length, 0);
        assert_eq!(s.retained_peak, 5);
        assert_eq!(s.diagnostics[0].category, "compression_ratio_exceeded");
    }
    #[test]
    fn invalid_and_oversized_header_stop_stream() {
        let mut p = Parser::new(
            "x",
            Limits {
                max_message_bytes: 3,
                ..Limits::default()
            },
        );
        p.feed(&[0, 0, 0, 0, 4]);
        let s = p.finish();
        assert_eq!(s.diagnostics[0].category, "message_too_large");
        let mut p = Parser::new("y", Limits::default());
        p.feed(&[9, 0, 0, 0, 0]);
        assert_eq!(
            p.finish().diagnostics[0].category,
            "invalid_compression_flag"
        );
    }

    #[test]
    fn finish_classifies_partial_header_and_payload() {
        let mut header = Parser::new("header", Limits::default());
        header.feed(&[0, 0, 0]);
        let report = header.finish();
        assert_eq!(report.diagnostics[0].category, "truncated_header");
        assert_eq!(report.diagnostics[0].stream_offset, 0);

        let mut body = Parser::new("body", Limits::default());
        body.feed(&[0, 0, 0, 0, 3, 0xaa]);
        let report = body.finish();
        assert_eq!(report.diagnostics[0].category, "truncated_payload");
        assert_eq!(report.diagnostics[0].declared_length, Some(3));
    }
}
