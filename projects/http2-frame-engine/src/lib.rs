//! Bounded HTTP/2 frame decoding and connection-sequence auditing.
use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct Config {
    pub max_frame_size: usize,
    pub max_buffer_bytes: usize,
    pub max_input_bytes: u64,
    pub max_errors: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
            max_buffer_bytes: 16_384,
            max_input_bytes: 64 * 1024 * 1024,
            max_errors: 10_000,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub offset: u64,
    pub length: u32,
    pub frame_type: u8,
    pub flags: u8,
    pub stream_id: u32,
    pub reserved_stream_bit: bool,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub offset: u64,
    pub code: &'static str,
    pub stream_id: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Frame(Frame),
    Error(Diagnostic),
}

/// Incremental decoder; it stores at most one bounded payload plus a 9-byte header.
pub struct Decoder {
    config: Config,
    offset: u64,
    frame_offset: u64,
    header: [u8; 9],
    header_len: usize,
    current: Option<Frame>,
    input_limited: bool,
    finished: bool,
}

impl Decoder {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            offset: 0,
            frame_offset: 0,
            header: [0; 9],
            header_len: 0,
            current: None,
            input_limited: false,
            finished: false,
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        if self.finished || self.input_limited || input.is_empty() {
            return out;
        }
        let remaining = self.config.max_input_bytes.saturating_sub(self.offset);
        let take = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(input.len());
        self.process(&input[..take], &mut out);
        if take < input.len() {
            self.error(&mut out, "input_limit_exceeded", None);
            self.input_limited = true;
        }
        out
    }

    pub fn finish(&mut self) -> Vec<Event> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut out = Vec::new();
        if !self.input_limited {
            if let Some(frame) = &self.current {
                self.error(&mut out, "truncated_payload", Some(frame.stream_id));
            } else if self.header_len != 0 {
                self.error(&mut out, "truncated_header", None);
            }
        }
        out
    }

    fn process(&mut self, mut bytes: &[u8], out: &mut Vec<Event>) {
        while !bytes.is_empty() {
            if self.current.is_none() {
                let n = (9 - self.header_len).min(bytes.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&bytes[..n]);
                self.header_len += n;
                self.offset += n as u64;
                bytes = &bytes[n..];
                if self.header_len < 9 {
                    continue;
                }
                let length =
                    u32::from_be_bytes([0, self.header[0], self.header[1], self.header[2]]);
                let raw_id =
                    u32::from_be_bytes(self.header[5..9].try_into().expect("fixed header slice"));
                let stream_id = raw_id & 0x7fff_ffff;
                if length as usize > 16_777_215
                    || length as usize > self.config.max_frame_size
                    || length as usize > self.config.max_buffer_bytes
                {
                    self.error(out, "frame_size_exceeded", Some(stream_id));
                    self.input_limited = true;
                    return;
                }
                let frame = Frame {
                    offset: self.frame_offset,
                    length,
                    frame_type: self.header[3],
                    flags: self.header[4],
                    stream_id,
                    reserved_stream_bit: raw_id & 0x8000_0000 != 0,
                    payload: Vec::with_capacity(length as usize),
                };
                self.header_len = 0;
                if length == 0 {
                    out.push(Event::Frame(frame));
                    self.frame_offset = self.offset;
                } else {
                    self.current = Some(frame);
                }
            } else {
                let (n, complete) = {
                    let frame = self.current.as_mut().expect("frame exists");
                    let n = ((frame.length as usize) - frame.payload.len()).min(bytes.len());
                    frame.payload.extend_from_slice(&bytes[..n]);
                    (n, frame.payload.len() == frame.length as usize)
                };
                self.offset += n as u64;
                bytes = &bytes[n..];
                if complete {
                    out.push(Event::Frame(self.current.take().expect("completed frame")));
                    self.frame_offset = self.offset;
                }
            }
        }
    }

    fn error(&self, out: &mut Vec<Event>, code: &'static str, stream_id: Option<u32>) {
        if out.iter().filter(|e| matches!(e, Event::Error(_))).count() < self.config.max_errors {
            out.push(Event::Error(Diagnostic {
                offset: if self.current.is_some() || self.header_len != 0 {
                    self.frame_offset
                } else {
                    self.offset
                },
                code,
                stream_id,
            }));
        }
    }
}

#[derive(Clone, Debug)]
pub struct AuditConfig {
    pub max_frame_size: u32,
}
impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
        }
    }
}

/// Tracks connection framing rules that require context across frames.
pub struct Auditor {
    config: AuditConfig,
    pending_settings: VecDeque<()>,
    continuation: Option<u32>,
}
impl Auditor {
    pub fn new(config: AuditConfig) -> Self {
        Self {
            config,
            pending_settings: VecDeque::new(),
            continuation: None,
        }
    }

    pub fn process(&mut self, frame: &Frame) -> Vec<Diagnostic> {
        let mut errors = validate_frame(frame);
        if frame.reserved_stream_bit {
            errors.push(diag(frame, "reserved_stream_bit"));
        }
        if let Some(expected) = self.continuation {
            if frame.frame_type != 9 || frame.stream_id != expected {
                errors.push(diag(frame, "continuation_sequence"));
                self.continuation = None;
            }
        } else if frame.frame_type == 9 {
            errors.push(diag(frame, "unexpected_continuation"));
        }
        match frame.frame_type {
            4 if frame.flags & 1 != 0 => {
                if self.pending_settings.pop_front().is_none() {
                    errors.push(diag(frame, "unexpected_settings_ack"));
                }
            }
            4 => {
                self.pending_settings.push_back(());
                for setting in frame.payload.as_chunks::<6>().0 {
                    if u16::from_be_bytes([setting[0], setting[1]]) == 5 {
                        let value =
                            u32::from_be_bytes(setting[2..6].try_into().expect("setting value"));
                        if (16_384..=16_777_215).contains(&value) {
                            self.config.max_frame_size = value;
                        }
                    }
                }
            }
            1 | 5 if frame.flags & 4 == 0 => self.continuation = Some(frame.stream_id),
            9 if frame.flags & 4 != 0 => self.continuation = None,
            _ => {}
        }
        if frame.length > self.config.max_frame_size {
            errors.push(diag(frame, "negotiated_frame_size_exceeded"));
        }
        errors
    }
}

fn diag(frame: &Frame, code: &'static str) -> Diagnostic {
    Diagnostic {
        offset: frame.offset,
        code,
        stream_id: Some(frame.stream_id),
    }
}

fn validate_frame(f: &Frame) -> Vec<Diagnostic> {
    let mut e = Vec::new();
    let bad = |code| Diagnostic {
        offset: f.offset,
        code,
        stream_id: Some(f.stream_id),
    };
    let mut payload_start = 0usize;
    let padded = f.flags & 0x8 != 0;
    if matches!(f.frame_type, 0 | 1 | 5) && f.stream_id == 0 {
        e.push(bad("invalid_stream_id"));
    }
    match f.frame_type {
        0 | 1 | 5 if padded => {
            if f.payload.is_empty() {
                e.push(bad("invalid_padding"));
            } else {
                let pad = f.payload[0] as usize;
                payload_start = 1;
                if pad > f.payload.len() - 1 {
                    e.push(bad("invalid_padding"));
                }
            }
        }
        _ => {}
    }
    match f.frame_type {
        0 => {}
        1 => {
            if f.flags & 0x20 != 0 {
                if f.payload.len().saturating_sub(payload_start) < 5 {
                    e.push(bad("invalid_headers_priority"));
                } else {
                    let dep = u32::from_be_bytes(
                        f.payload[payload_start..payload_start + 4]
                            .try_into()
                            .expect("priority dependency"),
                    ) & 0x7fff_ffff;
                    if dep == f.stream_id {
                        e.push(bad("self_dependency"));
                    }
                }
            }
        }
        2 => {
            if f.stream_id == 0 {
                e.push(bad("invalid_stream_id"));
            }
            if f.length != 5 {
                e.push(bad("invalid_priority_length"));
            } else if f.payload.len() >= 4
                && (u32::from_be_bytes(f.payload[..4].try_into().expect("dependency"))
                    & 0x7fff_ffff)
                    == f.stream_id
            {
                e.push(bad("self_dependency"));
            }
        }
        3 => {
            if f.stream_id == 0 {
                e.push(bad("invalid_stream_id"));
            }
            if f.length != 4 {
                e.push(bad("invalid_rst_stream_length"));
            }
        }
        4 => {
            if f.stream_id != 0 {
                e.push(bad("invalid_stream_id"));
            }
            if f.flags & 1 != 0 {
                if f.length != 0 {
                    e.push(bad("invalid_settings_ack"));
                }
            } else {
                if !f.length.is_multiple_of(6) {
                    e.push(bad("invalid_settings_length"));
                }
                for setting in f.payload.as_chunks::<6>().0 {
                    let id = u16::from_be_bytes([setting[0], setting[1]]);
                    let value = u32::from_be_bytes(setting[2..6].try_into().expect("setting"));
                    if id == 4 && value > 0x7fff_ffff {
                        e.push(bad("invalid_initial_window"));
                    }
                    if id == 5 && !(16_384..=16_777_215).contains(&value) {
                        e.push(bad("invalid_max_frame_size"));
                    }
                }
            }
        }
        6 => {
            if f.stream_id != 0 {
                e.push(bad("invalid_stream_id"));
            }
            if f.length != 8 {
                e.push(bad("invalid_ping_length"));
            }
        }
        7 => {
            if f.stream_id != 0 {
                e.push(bad("invalid_stream_id"));
            }
            if f.length < 8 {
                e.push(bad("invalid_goaway_length"));
            }
        }
        8 => {
            if f.length != 4 {
                e.push(bad("invalid_window_update_length"));
            } else if f.payload.len() >= 4
                && u32::from_be_bytes(f.payload[..4].try_into().expect("window increment"))
                    & 0x7fff_ffff
                    == 0
            {
                e.push(bad("zero_window_update"));
            }
        }
        9 if f.stream_id == 0 => e.push(bad("invalid_stream_id")),
        9 => {}
        _ => {}
    }
    if f.frame_type == 5 && f.payload.len().saturating_sub(payload_start) >= 4 {
        let promised = u32::from_be_bytes(
            f.payload[payload_start..payload_start + 4]
                .try_into()
                .expect("promised id"),
        );
        if promised & 0x7fff_ffff == 0 {
            e.push(bad("invalid_promised_stream_id"));
        }
    } else if f.frame_type == 5 && f.payload.len().saturating_sub(payload_start) < 4 {
        e.push(bad("invalid_push_promise_length"));
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wire(kind: u8, flags: u8, id: u32, payload: &[u8]) -> Vec<u8> {
        let n = payload.len();
        let mut b = vec![
            (n >> 16) as u8,
            (n >> 8) as u8,
            n as u8,
            kind,
            flags,
            0,
            0,
            0,
            0,
        ];
        b[5..9].copy_from_slice(&id.to_be_bytes());
        b.extend_from_slice(payload);
        b
    }
    fn frames(events: Vec<Event>) -> Vec<Frame> {
        events
            .into_iter()
            .filter_map(|e| {
                if let Event::Frame(f) = e {
                    Some(f)
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn arbitrary_fragmentation_and_incomplete_input_are_precise() {
        let bytes = wire(0, 0, 1, b"payload");
        let mut decoder = Decoder::new(Config::default());
        let mut decoded = Vec::new();
        for byte in bytes {
            decoded.extend(frames(decoder.feed(&[byte])));
        }
        assert_eq!(decoded[0].payload, b"payload");
        let mut decoder = Decoder::new(Config::default());
        decoder.feed(&[0, 0, 0, 0]);
        assert!(matches!(&decoder.finish()[0], Event::Error(e) if e.code == "truncated_header"));
        let mut decoder = Decoder::new(Config::default());
        decoder.feed(&wire(0, 0, 1, b"payload")[..12]);
        assert!(matches!(&decoder.finish()[0], Event::Error(e) if e.code == "truncated_payload"));
    }

    #[test]
    fn rejects_bounds_and_frame_level_constraints() {
        let mut decoder = Decoder::new(Config {
            max_frame_size: 2,
            ..Config::default()
        });
        assert!(
            matches!(&decoder.feed(&wire(0, 0, 1, b"abc"))[0], Event::Error(e) if e.code == "frame_size_exceeded")
        );
        let mut a = Auditor::new(AuditConfig::default());
        let mut d = Decoder::new(Config::default());
        let invalid = frames(d.feed(&wire(6, 0, 1, b"short!!!")));
        assert!(a
            .process(&invalid[0])
            .iter()
            .any(|e| e.code == "invalid_stream_id"));
        let d = frames(Decoder::new(Config::default()).feed(&wire(8, 0, 0, &[0, 0, 0, 0])));
        assert!(a
            .process(&d[0])
            .iter()
            .any(|e| e.code == "zero_window_update"));
    }

    #[test]
    fn audits_settings_ack_and_continuation_order() {
        let mut d = Decoder::new(Config::default());
        let mut a = Auditor::new(AuditConfig::default());
        let setting = frames(d.feed(&wire(4, 0, 0, &[])));
        assert!(a.process(&setting[0]).is_empty());
        let ack = frames(d.feed(&wire(4, 1, 0, &[])));
        assert!(a.process(&ack[0]).is_empty());
        let stray = frames(d.feed(&wire(9, 4, 1, &[])));
        assert!(a
            .process(&stray[0])
            .iter()
            .any(|e| e.code == "unexpected_continuation"));
        let headers = frames(d.feed(&wire(1, 0, 1, &[])));
        a.process(&headers[0]);
        let ping = frames(d.feed(&wire(6, 0, 0, &[0; 8])));
        assert!(a
            .process(&ping[0])
            .iter()
            .any(|e| e.code == "continuation_sequence"));
        let ack = frames(d.feed(&wire(4, 1, 0, &[])));
        assert!(a
            .process(&ack[0])
            .iter()
            .any(|e| e.code == "unexpected_settings_ack"));
    }
}
