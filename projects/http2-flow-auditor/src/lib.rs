//! Streaming HTTP/2 flow-control trace analysis.

use std::collections::BTreeMap;

pub const DEFAULT_WINDOW: i64 = 65_535;
pub const MAX_WINDOW: i64 = 0x7fff_ffff;

#[derive(Clone, Debug)]
pub struct Config {
    pub max_frame_size: usize,
    pub max_input_bytes: u64,
    pub max_streams: usize,
    pub max_findings: usize,
    pub initial_window: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
            max_input_bytes: 64 * 1024 * 1024,
            max_streams: 100_000,
            max_findings: 10_000,
            initial_window: DEFAULT_WINDOW,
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
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub offset: u64,
    pub code: &'static str,
    pub stream_id: Option<u32>,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodeEvent {
    Frame(Frame),
    Finding(Finding),
}

/// Incremental decoder. Its payload buffer never exceeds the configured frame cap.
pub struct Decoder {
    config: Config,
    offset: u64,
    frame_offset: u64,
    header: [u8; 9],
    header_len: usize,
    frame: Option<Frame>,
    findings: usize,
    stopped: bool,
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
            frame: None,
            findings: 0,
            stopped: false,
            finished: false,
        }
    }
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<DecodeEvent> {
        let mut out = Vec::new();
        if self.stopped || self.finished || bytes.is_empty() {
            return out;
        }
        let remain = self.config.max_input_bytes.saturating_sub(self.offset);
        if bytes.len() as u64 > remain {
            let take = usize::try_from(remain)
                .unwrap_or(usize::MAX)
                .min(bytes.len());
            let tail = &bytes[take..];
            bytes = &bytes[..take];
            self.process(bytes, &mut out);
            if !self.stopped {
                self.report(
                    &mut out,
                    Finding {
                        offset: self.offset,
                        code: "input_limit_exceeded",
                        stream_id: None,
                        message: format!(
                            "input exceeds configured limit of {} bytes",
                            self.config.max_input_bytes
                        ),
                    },
                );
                self.stopped = true;
            }
            let _ = tail;
        } else {
            self.process(bytes, &mut out);
        }
        out
    }
    pub fn finish(&mut self) -> Vec<DecodeEvent> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        if !self.stopped {
            if let Some(frame) = &self.frame {
                self.report(
                    &mut out,
                    Finding {
                        offset: self.frame_offset,
                        code: "truncated_payload",
                        stream_id: Some(frame.stream_id),
                        message: format!(
                            "frame payload truncated: expected {}, received {}",
                            frame.length,
                            frame.payload.len()
                        ),
                    },
                );
            } else if self.header_len != 0 {
                self.report(
                    &mut out,
                    Finding {
                        offset: self.frame_offset,
                        code: "truncated_header",
                        stream_id: None,
                        message: format!(
                            "frame header truncated: received {} of 9 bytes",
                            self.header_len
                        ),
                    },
                );
            }
        }
        out
    }
    fn process(&mut self, mut bytes: &[u8], out: &mut Vec<DecodeEvent>) {
        while !bytes.is_empty() && !self.stopped {
            if self.frame.is_none() {
                let n = (9 - self.header_len).min(bytes.len());
                self.header[self.header_len..self.header_len + n].copy_from_slice(&bytes[..n]);
                self.header_len += n;
                self.advance(n);
                bytes = &bytes[n..];
                if self.header_len < 9 {
                    continue;
                }
                let length =
                    u32::from_be_bytes([0, self.header[0], self.header[1], self.header[2]]);
                let sid = u32::from_be_bytes([
                    self.header[5],
                    self.header[6],
                    self.header[7],
                    self.header[8],
                ]);
                if length as usize > self.config.max_frame_size {
                    self.report(
                        out,
                        Finding {
                            offset: self.frame_offset,
                            code: "frame_size_exceeded",
                            stream_id: Some(sid & 0x7fff_ffff),
                            message: format!(
                                "frame payload length {length} exceeds configured limit {}",
                                self.config.max_frame_size
                            ),
                        },
                    );
                    self.stopped = true;
                    break;
                }
                if sid & 0x8000_0000 != 0 {
                    self.report(
                        out,
                        Finding {
                            offset: self.frame_offset,
                            code: "reserved_stream_bit",
                            stream_id: Some(sid & 0x7fff_ffff),
                            message: "reserved stream identifier bit is set".into(),
                        },
                    );
                }
                let frame = Frame {
                    offset: self.frame_offset,
                    length,
                    frame_type: self.header[3],
                    flags: self.header[4],
                    stream_id: sid & 0x7fff_ffff,
                    payload: Vec::new(),
                };
                self.header_len = 0;
                if length == 0 {
                    out.push(DecodeEvent::Frame(frame));
                    self.frame_offset = self.offset;
                } else {
                    let mut frame = frame;
                    frame.payload.reserve_exact(length as usize);
                    self.frame = Some(frame);
                }
            } else {
                let (n, complete) = {
                    let f = self.frame.as_mut().expect("frame exists");
                    let n = (f.length as usize - f.payload.len()).min(bytes.len());
                    f.payload.extend_from_slice(&bytes[..n]);
                    (n, f.payload.len() == f.length as usize)
                };
                self.advance(n);
                bytes = &bytes[n..];
                if complete {
                    let f = self.frame.take().expect("frame exists");
                    out.push(DecodeEvent::Frame(f));
                    self.frame_offset = self.offset;
                }
            }
        }
    }
    fn advance(&mut self, n: usize) {
        self.offset = self.offset.saturating_add(n as u64);
    }
    fn report(&mut self, out: &mut Vec<DecodeEvent>, finding: Finding) {
        if self.findings < self.config.max_findings {
            out.push(DecodeEvent::Finding(finding));
            self.findings += 1;
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Stream {
    pub window: i64,
    pub sent_data: u64,
    pub closed: bool,
}

#[derive(Clone, Debug)]
pub struct Summary {
    pub frames: u64,
    pub data_frames: u64,
    pub data_bytes: u64,
    pub streams: usize,
    pub findings: u64,
}

/// Sender-oriented window tracker. DATA and updates are interpreted for the
/// observed direction of travel. A SETTINGS initial-window change applies to
/// every known stream and may make a stream window negative.
pub struct Analyzer {
    config: Config,
    conn_window: i64,
    streams: BTreeMap<u32, Stream>,
    findings: Vec<Finding>,
    summary: Summary,
    max_seen_streams: usize,
}
impl Analyzer {
    pub fn new(config: Config) -> Self {
        Self {
            conn_window: DEFAULT_WINDOW,
            config,
            streams: BTreeMap::new(),
            findings: Vec::new(),
            summary: Summary {
                frames: 0,
                data_frames: 0,
                data_bytes: 0,
                streams: 0,
                findings: 0,
            },
            max_seen_streams: 0,
        }
    }
    pub fn process(&mut self, frame: &Frame) {
        self.summary.frames += 1;
        match frame.frame_type {
            0 => self.data(frame),
            4 => self.settings(frame),
            8 => self.window_update(frame),
            _ => {}
        }
    }
    fn data(&mut self, f: &Frame) {
        self.summary.data_frames += 1;
        if f.stream_id == 0 {
            self.push(
                f.offset,
                "invalid_stream_id",
                Some(0),
                "DATA frame must use a nonzero stream ID",
            );
            return;
        }
        let consumed = f.length as usize;
        if f.flags & 0x8 != 0 {
            if f.payload.is_empty() {
                self.push(
                    f.offset,
                    "invalid_padding",
                    Some(f.stream_id),
                    "padded DATA frame is missing its pad length",
                );
                return;
            }
            let pad = f.payload[0] as usize;
            if pad + 1 > f.payload.len() {
                self.push(
                    f.offset,
                    "invalid_padding",
                    Some(f.stream_id),
                    "DATA padding exceeds payload length",
                );
                return;
            }
            let _ = pad;
        }
        self.summary.data_bytes += consumed as u64;
        let connection_before = self.conn_window;
        self.conn_window -= consumed as i64;
        if connection_before < consumed as i64 {
            self.push(f.offset,"connection_send_blocked",Some(f.stream_id),format!("send of {consumed} flow-controlled bytes exceeds connection window {connection_before}"));
        }
        if self.conn_window < 0 {
            self.push(
                f.offset,
                "connection_window_underflow",
                Some(f.stream_id),
                format!(
                    "DATA consumes {consumed} bytes with connection window {}",
                    self.conn_window
                ),
            );
        }
        if !self.streams.contains_key(&f.stream_id) {
            if self.streams.len() >= self.config.max_streams {
                self.push(
                    f.offset,
                    "stream_limit_exceeded",
                    Some(f.stream_id),
                    format!(
                        "stream count exceeds configured limit {}",
                        self.config.max_streams
                    ),
                );
                return;
            }
            self.streams.insert(
                f.stream_id,
                Stream {
                    window: self.config.initial_window,
                    ..Stream::default()
                },
            );
        }
        let (stream_before, stream_window) = {
            let s = self.streams.get_mut(&f.stream_id).expect("inserted stream");
            let before = s.window;
            s.window -= consumed as i64;
            s.sent_data += consumed as u64;
            if f.flags & 1 != 0 {
                s.closed = true;
            }
            (before, s.window)
        };
        if stream_before < consumed as i64 {
            self.push(f.offset,"stream_send_blocked",Some(f.stream_id),format!("send of {consumed} flow-controlled bytes exceeds stream window {stream_before}"));
        }
        if stream_window < 0 {
            self.push(
                f.offset,
                "stream_window_underflow",
                Some(f.stream_id),
                format!("DATA consumes {consumed} bytes with stream window {stream_window}"),
            );
        }
        self.summary.streams = self.streams.len();
        self.max_seen_streams = self.max_seen_streams.max(self.streams.len());
    }
    fn settings(&mut self, f: &Frame) {
        if f.stream_id != 0 {
            self.push(
                f.offset,
                "invalid_stream_id",
                Some(f.stream_id),
                "SETTINGS frame must use stream ID zero",
            );
            return;
        }
        if f.flags & 1 != 0 {
            if !f.payload.is_empty() {
                self.push(
                    f.offset,
                    "invalid_settings_ack",
                    None,
                    "SETTINGS ACK must have an empty payload",
                );
            }
            return;
        }
        if !f.payload.len().is_multiple_of(6) {
            self.push(
                f.offset,
                "invalid_settings_length",
                None,
                "SETTINGS payload length must be a multiple of six",
            );
            return;
        }
        for setting in f.payload.as_chunks::<6>().0 {
            if u16::from_be_bytes([setting[0], setting[1]]) == 4 {
                let value = u32::from_be_bytes([setting[2], setting[3], setting[4], setting[5]]);
                if value as i64 > MAX_WINDOW {
                    self.push(
                        f.offset,
                        "invalid_initial_window",
                        None,
                        "SETTINGS_INITIAL_WINDOW_SIZE exceeds 2^31-1",
                    );
                    continue;
                }
                let delta = value as i64 - self.config.initial_window;
                self.config.initial_window = value as i64;
                let overflowed: Vec<u32> = self
                    .streams
                    .iter_mut()
                    .filter_map(|(id, s)| {
                        s.window += delta;
                        (s.window > MAX_WINDOW).then_some(*id)
                    })
                    .collect();
                for id in overflowed {
                    self.push(
                        f.offset,
                        "stream_window_overflow",
                        Some(id),
                        "initial-window adjustment exceeds 2^31-1",
                    );
                }
            }
        }
    }
    fn window_update(&mut self, f: &Frame) {
        if f.length != 4 {
            self.push(
                f.offset,
                "invalid_window_update_length",
                Some(f.stream_id),
                "WINDOW_UPDATE payload must be four bytes",
            );
            return;
        }
        let inc = u32::from_be_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]])
            & 0x7fff_ffff;
        if inc == 0 {
            self.push(
                f.offset,
                "zero_window_update",
                Some(f.stream_id),
                "WINDOW_UPDATE increment must be nonzero",
            );
            return;
        }
        if f.stream_id == 0 {
            let next = self.conn_window + inc as i64;
            if next > MAX_WINDOW {
                self.push(
                    f.offset,
                    "connection_window_overflow",
                    None,
                    "WINDOW_UPDATE exceeds 2^31-1 connection window",
                );
            } else {
                self.conn_window = next;
            }
        } else if let Some(s) = self.streams.get_mut(&f.stream_id) {
            let next = s.window + inc as i64;
            if next > MAX_WINDOW {
                self.push(
                    f.offset,
                    "stream_window_overflow",
                    Some(f.stream_id),
                    "WINDOW_UPDATE exceeds 2^31-1 stream window",
                );
            } else {
                s.window = next;
            }
        } else {
            self.push(
                f.offset,
                "update_unknown_stream",
                Some(f.stream_id),
                "WINDOW_UPDATE references a stream with no observed DATA",
            );
        }
    }
    /// Call at end of trace. Reports windows that prevented a subsequent send
    /// opportunity, based on an observed DATA attempt at the same offset.
    pub fn blocked_opportunity(&mut self, offset: u64, stream_id: u32, bytes: u32) {
        if self.conn_window <= 0 {
            self.push(
                offset,
                "connection_send_blocked",
                Some(stream_id),
                format!(
                    "send of {bytes} bytes blocked by connection window {}",
                    self.conn_window
                ),
            );
        }
        if let Some(s) = self.streams.get(&stream_id) {
            if s.window <= 0 {
                self.push(
                    offset,
                    "stream_send_blocked",
                    Some(stream_id),
                    format!(
                        "send of {bytes} bytes blocked by stream window {}",
                        s.window
                    ),
                );
            }
        }
    }
    pub fn finding(&mut self, f: Finding) {
        self.push(f.offset, f.code, f.stream_id, f.message);
    }
    fn push(
        &mut self,
        offset: u64,
        code: &'static str,
        stream_id: Option<u32>,
        message: impl Into<String>,
    ) {
        self.summary.findings += 1;
        if self.findings.len() < self.config.max_findings {
            self.findings.push(Finding {
                offset,
                code,
                stream_id,
                message: message.into(),
            });
        }
    }
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
    pub fn summary(&self) -> &Summary {
        &self.summary
    }
    pub fn windows(&self) -> (i64, &BTreeMap<u32, Stream>) {
        (self.conn_window, &self.streams)
    }
}

pub fn frame_kind(code: &str) -> &'static str {
    match code {
        "connection_window_underflow" | "stream_window_underflow" => "window_underflow",
        "connection_window_overflow" | "stream_window_overflow" => "illegal_update",
        "connection_send_blocked" | "stream_send_blocked" => "blocked_send",
        "truncated_header" | "truncated_payload" => "incomplete_trace",
        _ => "protocol_error",
    }
}
