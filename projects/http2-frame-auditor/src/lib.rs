use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct Config {
    pub max_frame_size: usize,
    pub max_input_bytes: u64,
    pub max_streams: usize,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
            max_input_bytes: 64 * 1024 * 1024,
            max_streams: 100_000,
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
pub enum Event {
    Frame(Frame),
    Finding(Finding),
}
pub struct Decoder {
    cfg: Config,
    buf: Vec<u8>,
    offset: u64,
    stopped: bool,
    finished: bool,
}
impl Decoder {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            buf: Vec::new(),
            offset: 0,
            stopped: false,
            finished: false,
        }
    }
    pub fn feed(&mut self, mut input: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        if self.stopped || self.finished {
            return out;
        }
        let rem = self.cfg.max_input_bytes.saturating_sub(self.offset);
        if input.len() as u64 > rem {
            input = &input[..usize::try_from(rem).unwrap_or(usize::MAX)];
            self.stopped = true;
        }
        self.buf.extend_from_slice(input);
        self.offset += input.len() as u64;
        loop {
            if self.buf.len() < 9 {
                break;
            }
            let n = ((self.buf[0] as usize) << 16)
                | ((self.buf[1] as usize) << 8)
                | self.buf[2] as usize;
            let sid = u32::from_be_bytes([self.buf[5], self.buf[6], self.buf[7], self.buf[8]]);
            let id = sid & 0x7fff_ffff;
            if n > self.cfg.max_frame_size {
                out.push(Event::Finding(Finding {
                    offset: self.offset - self.buf.len() as u64,
                    code: "frame_size_exceeded",
                    stream_id: Some(id),
                    message: format!(
                        "payload length {n} exceeds configured maximum {}",
                        self.cfg.max_frame_size
                    ),
                }));
                self.stopped = true;
                self.buf.clear();
                break;
            }
            if self.buf.len() < 9 + n {
                break;
            }
            let raw = self.buf.drain(..9 + n).collect::<Vec<_>>();
            let off = self.offset - self.buf.len() as u64;
            if sid >> 31 != 0 {
                out.push(Event::Finding(Finding {
                    offset: off,
                    code: "reserved_stream_bit",
                    stream_id: Some(id),
                    message: "reserved stream identifier bit is set".into(),
                }));
            }
            out.push(Event::Frame(Frame {
                offset: off,
                length: n as u32,
                frame_type: raw[3],
                flags: raw[4],
                stream_id: id,
                payload: raw[9..].to_vec(),
            }));
        }
        if self.stopped {
            out.push(Event::Finding(Finding {
                offset: self.offset,
                code: "input_limit_exceeded",
                stream_id: None,
                message: "configured input byte limit reached".into(),
            }));
        }
        out
    }
    pub fn finish(&mut self) -> Vec<Event> {
        if self.finished {
            return vec![];
        }
        self.finished = true;
        if self.buf.is_empty() || self.stopped {
            return vec![];
        }
        let off = self.offset - self.buf.len() as u64;
        let (code, id, msg) = if self.buf.len() < 9 {
            (
                "truncated_header",
                None,
                format!("received {} of 9 header bytes", self.buf.len()),
            )
        } else {
            (
                "truncated_payload",
                Some(
                    u32::from_be_bytes([self.buf[5], self.buf[6], self.buf[7], self.buf[8]])
                        & 0x7fff_ffff,
                ),
                format!(
                    "received {} of {} payload bytes",
                    self.buf.len() - 9,
                    ((self.buf[0] as usize) << 16)
                        | ((self.buf[1] as usize) << 8)
                        | self.buf[2] as usize
                ),
            )
        };
        vec![Event::Finding(Finding {
            offset: off,
            code,
            stream_id: id,
            message: msg,
        })]
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Open,
    HalfClosedRemote,
    Closed,
}
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub frames: u64,
    pub findings: u64,
    pub streams: usize,
}
pub struct Analyzer {
    cfg: Config,
    streams: BTreeMap<u32, State>,
    last_client: u32,
    findings: Vec<Finding>,
    summary: Summary,
}
impl Analyzer {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            streams: BTreeMap::new(),
            last_client: 0,
            findings: vec![],
            summary: Summary::default(),
        }
    }
    pub fn process(&mut self, f: &Frame) {
        self.summary.frames += 1;
        let invalid = |code, msg: &str| Finding {
            offset: f.offset,
            code,
            stream_id: Some(f.stream_id),
            message: msg.into(),
        };
        match f.frame_type {
            0 | 1 => {
                if f.stream_id == 0 {
                    self.push(invalid(
                        "invalid_stream_id",
                        "stream frame requires nonzero stream ID",
                    ));
                    return;
                }
                if f.frame_type == 1 && f.length == 0 {
                    self.push(invalid("invalid_headers", "HEADERS payload is empty"));
                }
                if !self.streams.contains_key(&f.stream_id) {
                    if f.stream_id.is_multiple_of(2) || f.stream_id <= self.last_client {
                        self.push(invalid(
                            "invalid_stream_transition",
                            "new client stream ID must be odd and increase monotonically",
                        ));
                        return;
                    }
                    if self.streams.len() >= self.cfg.max_streams {
                        self.push(invalid("stream_limit_exceeded", "stream limit exceeded"));
                        return;
                    }
                    self.last_client = f.stream_id;
                    self.streams.insert(f.stream_id, State::Open);
                }
                let state = self.streams[&f.stream_id];
                if state != State::Open {
                    self.push(invalid(
                        "frame_on_closed_stream",
                        "frame received on remotely closed stream",
                    ));
                    return;
                }
                if f.flags & 1 != 0 {
                    self.streams.insert(f.stream_id, State::HalfClosedRemote);
                }
            }
            3 => {
                if f.stream_id == 0 || f.length != 4 {
                    self.push(invalid(
                        "invalid_rst_stream",
                        "RST_STREAM requires nonzero stream and four-byte payload",
                    ));
                } else if self.streams.insert(f.stream_id, State::Closed).is_none() {
                    self.push(invalid(
                        "invalid_stream_transition",
                        "RST_STREAM references idle stream",
                    ));
                }
            }
            4 => {
                if f.stream_id != 0 {
                    self.push(invalid(
                        "invalid_stream_id",
                        "SETTINGS must use stream zero",
                    ));
                }
                if f.flags & 1 != 0 && f.length != 0 {
                    self.push(invalid(
                        "invalid_settings_ack",
                        "SETTINGS ACK payload must be empty",
                    ));
                } else if f.flags & 1 == 0 && !f.length.is_multiple_of(6) {
                    self.push(invalid(
                        "invalid_settings_length",
                        "SETTINGS payload length must be divisible by six",
                    ));
                }
            }
            6 => {
                if f.stream_id != 0 || f.length != 8 {
                    self.push(invalid(
                        "invalid_ping",
                        "PING requires stream zero and eight-byte payload",
                    ));
                }
            }
            7 => {
                if f.stream_id != 0 || f.length < 8 {
                    self.push(invalid(
                        "invalid_goaway",
                        "GOAWAY requires stream zero and at least eight bytes",
                    ));
                }
            }
            8 => {
                if f.length != 4 {
                    self.push(invalid(
                        "invalid_window_update_length",
                        "WINDOW_UPDATE payload must be four bytes",
                    ));
                } else if u32::from_be_bytes([
                    f.payload[0],
                    f.payload[1],
                    f.payload[2],
                    f.payload[3],
                ]) & 0x7fff_ffff
                    == 0
                {
                    self.push(invalid(
                        "zero_window_update",
                        "WINDOW_UPDATE increment must be nonzero",
                    ));
                }
            }
            9 if f.stream_id == 0 => {
                self.push(invalid(
                    "invalid_stream_id",
                    "CONTINUATION requires nonzero stream ID",
                ));
            }
            _ => {}
        }
        self.summary.streams = self.streams.len();
    }
    fn push(&mut self, f: Finding) {
        self.findings.push(f);
        self.summary.findings = self.findings.len() as u64
    }
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
    pub fn summary(&self) -> &Summary {
        &self.summary
    }
}
