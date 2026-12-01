use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;

pub const CLIENT_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const INITIAL_WINDOW: i64 = 65_535;
const MAX_WINDOW: i64 = 0x7fff_ffff;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_frame_size: usize,
    pub max_header_block_size: usize,
    pub max_capture_size: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
            max_header_block_size: 64 * 1024,
            max_capture_size: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub offset: u64,
    pub length: u32,
    pub kind: u8,
    pub flags: u8,
    pub stream_id: u32,
    pub payload: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    CaptureLimit,
    FrameTooLarge { offset: u64, length: usize },
    InvalidReservedBit { offset: u64 },
    InputAfterFinish,
    HeaderBlockTooLarge { stream_id: u32 },
}
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecodeError {}

/// Incremental decoder; input is retained only until complete frames are emitted.
pub struct Decoder {
    limits: Limits,
    buf: Vec<u8>,
    offset: u64,
    seen: usize,
    finished: bool,
}
impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            buf: Vec::new(),
            offset: 0,
            seen: 0,
            finished: false,
        }
    }
    pub fn push(&mut self, mut input: &[u8]) -> Result<Vec<Frame>, DecodeError> {
        if self.finished {
            return Err(DecodeError::InputAfterFinish);
        }
        if self
            .seen
            .checked_add(input.len())
            .filter(|n| *n <= self.limits.max_capture_size)
            .is_none()
        {
            return Err(DecodeError::CaptureLimit);
        }
        self.seen += input.len();
        let mut frames = Vec::new();
        while !input.is_empty() {
            let need = if self.buf.len() < 9 {
                9 - self.buf.len()
            } else {
                let n = ((self.buf[0] as usize) << 16)
                    | ((self.buf[1] as usize) << 8)
                    | self.buf[2] as usize;
                if n > self.limits.max_frame_size {
                    return Err(DecodeError::FrameTooLarge {
                        offset: self.offset,
                        length: n,
                    });
                }
                9 + n - self.buf.len()
            };
            let take = need.min(input.len());
            self.buf.extend_from_slice(&input[..take]);
            input = &input[take..];
            if self.buf.len() >= 9 {
                let n = ((self.buf[0] as usize) << 16)
                    | ((self.buf[1] as usize) << 8)
                    | self.buf[2] as usize;
                if n > self.limits.max_frame_size {
                    return Err(DecodeError::FrameTooLarge {
                        offset: self.offset,
                        length: n,
                    });
                }
            }
            if self.buf.len() >= 9 {
                let n = ((self.buf[0] as usize) << 16)
                    | ((self.buf[1] as usize) << 8)
                    | self.buf[2] as usize;
                if self.buf.len() == 9 + n {
                    let id =
                        u32::from_be_bytes([self.buf[5], self.buf[6], self.buf[7], self.buf[8]]);
                    if id & 0x8000_0000 != 0 {
                        return Err(DecodeError::InvalidReservedBit {
                            offset: self.offset,
                        });
                    }
                    frames.push(Frame {
                        offset: self.offset,
                        length: n as u32,
                        kind: self.buf[3],
                        flags: self.buf[4],
                        stream_id: id,
                        payload: self.buf[9..].to_vec(),
                    });
                    self.offset += (9 + n) as u64;
                    self.buf.clear();
                }
            }
        }
        Ok(frames)
    }
    pub fn finish(&mut self) -> bool {
        self.finished = true;
        !self.buf.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Finding {
    pub code: String,
    pub severity: &'static str,
    pub offset: Option<u64>,
    pub stream_id: Option<u32>,
    pub message: String,
    pub provenance: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FrameRecord {
    pub offset: u64,
    pub length: u32,
    pub frame_type: u8,
    pub flags: u8,
    pub stream_id: u32,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Report {
    pub frames: Vec<FrameRecord>,
    pub findings: Vec<Finding>,
}
#[derive(Clone)]
struct Stream {
    recv: i64,
    send: i64,
    open: bool,
    last_data: u64,
}
struct Analyzer {
    streams: BTreeMap<u32, Stream>,
    conn_recv: i64,
    conn_send: i64,
    peer_initial: i64,
    max_frame: usize,
    last_offset: u64,
    findings: Vec<Finding>,
}
impl Analyzer {
    fn new() -> Self {
        Self {
            streams: BTreeMap::new(),
            conn_recv: INITIAL_WINDOW,
            conn_send: INITIAL_WINDOW,
            peer_initial: INITIAL_WINDOW,
            max_frame: 16_384,
            last_offset: 0,
            findings: Vec::new(),
        }
    }
    fn finding(&mut self, code: &str, offset: u64, sid: Option<u32>, msg: String) {
        self.findings.push(Finding {
            code: code.into(),
            severity: "error",
            offset: Some(offset),
            stream_id: sid,
            message: msg,
            provenance: "frame header and payload".into(),
        })
    }
    fn stream(&mut self, id: u32, off: u64) -> &mut Stream {
        self.streams.entry(id).or_insert(Stream {
            recv: INITIAL_WINDOW,
            send: self.peer_initial,
            open: true,
            last_data: off,
        })
    }
    fn process(&mut self, f: &Frame) {
        self.last_offset = f.offset;
        match f.kind {
            0 => {
                if f.stream_id == 0 {
                    self.finding(
                        "data_on_connection",
                        f.offset,
                        None,
                        "DATA requires a stream identifier".into(),
                    );
                    return;
                }
                let len = f.length as i64;
                let padding = if f.flags & 8 != 0 {
                    f.payload.first().copied().unwrap_or(255) as i64 + 1
                } else {
                    0
                };
                let amount = (len - padding).max(0);
                let under_conn = self.conn_recv < amount;
                self.conn_recv -= amount;
                let (under, closed) = {
                    let s = self.stream(f.stream_id, f.offset);
                    s.last_data = f.offset;
                    let u = s.recv < amount;
                    s.recv -= amount;
                    if f.flags & 1 != 0 {
                        s.open = false
                    }
                    (u, !s.open)
                };
                if under_conn {
                    self.finding(
                        "connection_window_underflow",
                        f.offset,
                        Some(f.stream_id),
                        format!("DATA consumes {amount} bytes beyond connection receive window"),
                    );
                } else if under {
                    self.finding(
                        "stream_window_underflow",
                        f.offset,
                        Some(f.stream_id),
                        format!("DATA consumes {amount} bytes beyond stream receive window"),
                    );
                } else if closed && f.flags & 1 == 0 {
                    self.finding(
                        "data_after_end_stream",
                        f.offset,
                        Some(f.stream_id),
                        "DATA received after stream closure".into(),
                    );
                }
            }
            1 => {
                if f.stream_id == 0 {
                    self.finding(
                        "headers_on_connection",
                        f.offset,
                        None,
                        "HEADERS requires a stream identifier".into(),
                    );
                } else {
                    let closed = {
                        let s = self.stream(f.stream_id, f.offset);
                        let was = !s.open;
                        if f.flags & 1 != 0 {
                            s.open = false
                        }
                        was
                    };
                    if closed {
                        self.finding(
                            "headers_after_close",
                            f.offset,
                            Some(f.stream_id),
                            "HEADERS received on a closed stream".into(),
                        );
                    }
                }
            }
            3 => {
                if f.stream_id == 0 || f.payload.len() != 4 {
                    self.finding(
                        "invalid_rst_stream",
                        f.offset,
                        Some(f.stream_id),
                        "RST_STREAM requires a stream and four-byte error code".into(),
                    );
                } else {
                    self.stream(f.stream_id, f.offset).open = false;
                }
            }
            4 => {
                if f.stream_id != 0
                    || !f.length.is_multiple_of(6)
                    || f.flags & 1 != 0 && f.length != 0
                {
                    self.finding(
                        "invalid_settings",
                        f.offset,
                        None,
                        "SETTINGS must be connection-scoped and contain six-byte entries".into(),
                    );
                } else {
                    for e in f.payload.chunks(6) {
                        let id = u16::from_be_bytes([e[0], e[1]]);
                        let v = u32::from_be_bytes([e[2], e[3], e[4], e[5]]);
                        if id == 4 {
                            if v > MAX_WINDOW as u32 {
                                self.finding(
                                    "invalid_initial_window",
                                    f.offset,
                                    None,
                                    "SETTINGS_INITIAL_WINDOW_SIZE exceeds 2^31-1".into(),
                                );
                                continue;
                            }
                            let delta = v as i64 - self.peer_initial;
                            self.peer_initial = v as i64;
                            let ids: Vec<u32> = self.streams.keys().copied().collect();
                            for sid in ids {
                                let s = self.streams.get_mut(&sid).unwrap();
                                s.send += delta;
                                if s.send > MAX_WINDOW {
                                    self.finding(
                                        "stream_window_overflow",
                                        f.offset,
                                        Some(sid),
                                        "initial window update overflows stream window".into(),
                                    );
                                }
                            }
                        } else if id == 5 {
                            if !(16_384..=16_777_215).contains(&v) {
                                self.finding(
                                    "invalid_max_frame_size",
                                    f.offset,
                                    None,
                                    "SETTINGS_MAX_FRAME_SIZE is outside the permitted range".into(),
                                );
                            } else {
                                self.max_frame = v as usize;
                            }
                        }
                    }
                }
            }
            7 => {
                if f.stream_id != 0 || f.length < 8 {
                    self.finding(
                        "invalid_goaway",
                        f.offset,
                        None,
                        "GOAWAY requires connection scope and at least eight bytes".into(),
                    );
                } else {
                    let ids: Vec<u32> = self
                        .streams
                        .iter()
                        .filter(|(id, s)| {
                            **id > u32::from_be_bytes([
                                f.payload[0] & 0x7f,
                                f.payload[1],
                                f.payload[2],
                                f.payload[3],
                            ]) && s.open
                        })
                        .map(|(id, _)| *id)
                        .collect();
                    for id in ids {
                        self.streams.get_mut(&id).unwrap().open = false;
                    }
                }
            }
            8 => {
                if f.length != 4 {
                    self.finding(
                        "invalid_window_update",
                        f.offset,
                        (f.stream_id != 0).then_some(f.stream_id),
                        "WINDOW_UPDATE payload must be four bytes".into(),
                    );
                } else {
                    let increment = u32::from_be_bytes([
                        f.payload[0] & 0x7f,
                        f.payload[1],
                        f.payload[2],
                        f.payload[3],
                    ]) as i64;
                    if increment == 0 {
                        self.finding(
                            "zero_window_update",
                            f.offset,
                            (f.stream_id != 0).then_some(f.stream_id),
                            "WINDOW_UPDATE increment must be nonzero".into(),
                        );
                    } else if f.stream_id == 0 {
                        self.conn_send += increment;
                        if self.conn_send > MAX_WINDOW {
                            self.conn_send = MAX_WINDOW;
                            self.finding(
                                "connection_window_overflow",
                                f.offset,
                                None,
                                "connection send window exceeds 2^31-1".into(),
                            );
                        }
                    } else {
                        let s = self.stream(f.stream_id, f.offset);
                        s.send += increment;
                        if s.send > MAX_WINDOW {
                            self.finding(
                                "stream_window_overflow",
                                f.offset,
                                Some(f.stream_id),
                                "stream send window exceeds 2^31-1".into(),
                            );
                        }
                    }
                }
            }
            9 => { /* CONTINUATION contributes to bounded block size at decoder level below. */ }
            _ => {}
        }
    }
}

pub fn analyze(input: &[u8], limits: Limits) -> Result<Report, DecodeError> {
    let mut decoder = Decoder::new(limits);
    let frames = decoder.push(input)?;
    let truncated = decoder.finish();
    let mut a = Analyzer::new();
    let mut records = Vec::new();
    let mut block_sizes: BTreeMap<u32, usize> = BTreeMap::new();
    for f in &frames {
        records.push(FrameRecord {
            offset: f.offset,
            length: f.length,
            frame_type: f.kind,
            flags: f.flags,
            stream_id: f.stream_id,
        });
        if f.kind == 1 && f.flags & 4 == 0 {
            block_sizes.insert(f.stream_id, f.payload.len());
        } else if f.kind == 9 {
            let size = block_sizes.entry(f.stream_id).or_default();
            *size = size.saturating_add(f.payload.len());
            if *size > limits.max_header_block_size {
                return Err(DecodeError::HeaderBlockTooLarge {
                    stream_id: f.stream_id,
                });
            } else if f.flags & 4 != 0 {
                block_sizes.remove(&f.stream_id);
            }
        }
        a.process(f);
    }
    if truncated {
        a.findings.push(Finding {
            code: "incomplete_capture".into(),
            severity: "warning",
            offset: Some(decoder.offset),
            stream_id: None,
            message: "capture ends inside an HTTP/2 frame".into(),
            provenance: "decoder retained partial frame header or payload".into(),
        });
    }
    for (id, s) in &a.streams {
        if s.open
            && a.last_offset.saturating_sub(s.last_data)
                >= (limits.max_capture_size as u64 / 4).max(65_535)
        {
            a.findings.push(Finding {
                code: "stream_stall".into(),
                severity: "warning",
                offset: Some(a.last_offset),
                stream_id: Some(*id),
                message: "stream remained open without DATA progress".into(),
                provenance: "stream lifecycle and last DATA frame offset".into(),
            });
        }
    }
    Ok(Report {
        frames: records,
        findings: a.findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(kind: u8, flags: u8, id: u32, payload: &[u8]) -> Vec<u8> {
        let n = payload.len();
        let mut v = vec![(n >> 16) as u8, (n >> 8) as u8, n as u8, kind, flags];
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(payload);
        v
    }
    #[test]
    fn incremental_and_flow_underflow() {
        let b = frame(0, 0, 1, &vec![0; 65_536]);
        let mut d = Decoder::new(Limits {
            max_frame_size: 70_000,
            ..Limits::default()
        });
        let mut out = Vec::new();
        for c in b.chunks(17) {
            out.extend(d.push(c).unwrap());
        }
        assert_eq!(out.len(), 1);
        let report = analyze(
            &b,
            Limits {
                max_frame_size: 70_000,
                ..Limits::default()
            },
        )
        .unwrap();
        assert!(report
            .findings
            .iter()
            .any(|f| f.code == "connection_window_underflow"));
    }
    #[test]
    fn detects_truncation_and_is_deterministic() {
        let mut b = frame(1, 0, 1, &[]);
        b.extend_from_slice(&[0, 0]);
        let r = analyze(&b, Limits::default()).unwrap();
        assert_eq!(r.findings[0].code, "incomplete_capture");
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            serde_json::to_string(&analyze(&b, Limits::default()).unwrap()).unwrap()
        );
    }
}
