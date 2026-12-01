//! Bounded incremental HTTP/2 frame boundary decoder.
//!
//! This module deliberately does not interpret frame semantics. It validates the
//! 9-byte wire header, enforces resource limits, and yields complete frames for
//! the connection-level auditor.

/// Resource limits for [`Decoder`].
#[derive(Clone, Debug)]
pub struct Config {
    /// Largest payload accepted, in bytes.
    pub max_frame_size: usize,
    /// Maximum total input accepted over the lifetime of this decoder.
    pub max_input_bytes: u64,
    /// Maximum diagnostics retained/emitted by this decoder.
    pub max_diagnostics: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_frame_size: 16_384,
            max_input_bytes: 64 * 1024 * 1024,
            max_diagnostics: 32,
        }
    }
}

/// A fully decoded frame. `offset` is the absolute offset of its first header byte.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub offset: u64,
    pub length: u32,
    pub frame_type: u8,
    pub flags: u8,
    /// The 31-bit stream identifier; the reserved bit is reported separately.
    pub stream_id: u32,
    pub reserved_stream_bit: bool,
    pub payload: Vec<u8>,
}

/// Decoder-level failure with a stable absolute byte offset.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub offset: u64,
    pub code: &'static str,
    pub message: String,
}

/// Output produced as input arrives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Frame(Frame),
    Diagnostic(Diagnostic),
}

/// Incremental frame decoder with a single-frame bounded working buffer.
pub struct Decoder {
    config: Config,
    input_offset: u64,
    frame_offset: u64,
    header: [u8; 9],
    header_len: usize,
    current: Option<Frame>,
    diagnostics: usize,
    stopped: bool,
    finished: bool,
}

impl Decoder {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            input_offset: 0,
            frame_offset: 0,
            header: [0; 9],
            header_len: 0,
            current: None,
            diagnostics: 0,
            stopped: false,
            finished: false,
        }
    }

    /// Supply another chunk. The decoder owns at most one payload, bounded by
    /// `max_frame_size`; input after a terminal limit/error is ignored.
    pub fn feed(&mut self, mut bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        if self.stopped || self.finished || bytes.is_empty() {
            return events;
        }

        let remaining = self
            .config
            .max_input_bytes
            .saturating_sub(self.input_offset);
        if (bytes.len() as u64) > remaining {
            let accepted = usize::try_from(remaining).unwrap_or(usize::MAX);
            bytes = &bytes[..accepted.min(bytes.len())];
            self.process(bytes, &mut events);
            if !self.stopped {
                self.emit(
                    &mut events,
                    Diagnostic {
                        offset: self.input_offset,
                        code: "input_limit_exceeded",
                        message: format!(
                            "input exceeds configured limit of {} bytes",
                            self.config.max_input_bytes
                        ),
                    },
                );
                self.stopped = true;
            }
        } else {
            self.process(bytes, &mut events);
        }
        events
    }

    /// Signal end of stream and diagnose any incomplete header or payload.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if self.finished || self.stopped {
            self.finished = true;
            return events;
        }
        self.finished = true;
        if let Some(frame) = &self.current {
            let have = frame.payload.len();
            self.emit(
                &mut events,
                Diagnostic {
                    offset: self.frame_offset,
                    code: "truncated_payload",
                    message: format!(
                        "frame payload truncated: expected {} bytes, received {}",
                        frame.length, have
                    ),
                },
            );
        } else if self.header_len != 0 {
            self.emit(
                &mut events,
                Diagnostic {
                    offset: self.frame_offset,
                    code: "truncated_header",
                    message: format!(
                        "frame header truncated: received {} of 9 bytes",
                        self.header_len
                    ),
                },
            );
        }
        events
    }

    fn process(&mut self, mut bytes: &[u8], events: &mut Vec<Event>) {
        while !bytes.is_empty() && !self.stopped {
            if self.current.is_none() {
                let take = (9 - self.header_len).min(bytes.len());
                self.header[self.header_len..self.header_len + take]
                    .copy_from_slice(&bytes[..take]);
                self.header_len += take;
                self.advance(take);
                bytes = &bytes[take..];
                if self.header_len != 9 {
                    continue;
                }

                let length =
                    u32::from_be_bytes([0, self.header[0], self.header[1], self.header[2]]);
                if length as usize > self.config.max_frame_size {
                    self.emit(
                        events,
                        Diagnostic {
                            offset: self.frame_offset,
                            code: "frame_size_exceeded",
                            message: format!(
                                "frame payload length {} exceeds configured limit {}",
                                length, self.config.max_frame_size
                            ),
                        },
                    );
                    self.stopped = true;
                    break;
                }
                let raw_stream_id = u32::from_be_bytes([
                    self.header[5],
                    self.header[6],
                    self.header[7],
                    self.header[8],
                ]);
                let frame = Frame {
                    offset: self.frame_offset,
                    length,
                    frame_type: self.header[3],
                    flags: self.header[4],
                    stream_id: raw_stream_id & 0x7fff_ffff,
                    reserved_stream_bit: raw_stream_id & 0x8000_0000 != 0,
                    payload: Vec::new(),
                };
                self.header_len = 0;
                if length == 0 {
                    events.push(Event::Frame(frame));
                    self.frame_offset = self.input_offset;
                } else {
                    // This allocation cannot exceed the configured per-frame cap.
                    let mut frame = frame;
                    frame.payload.reserve_exact(length as usize);
                    self.current = Some(frame);
                }
            } else {
                let take = {
                    let frame = self.current.as_mut().expect("current frame exists");
                    let needed = frame.length as usize - frame.payload.len();
                    let take = needed.min(bytes.len());
                    frame.payload.extend_from_slice(&bytes[..take]);
                    take
                };
                self.advance(take);
                bytes = &bytes[take..];
                let complete = self
                    .current
                    .as_ref()
                    .is_some_and(|frame| frame.payload.len() == frame.length as usize);
                if complete {
                    let complete = self.current.take().expect("current frame exists");
                    events.push(Event::Frame(complete));
                    self.frame_offset = self.input_offset;
                }
            }
        }
    }

    fn advance(&mut self, count: usize) {
        self.input_offset = self.input_offset.saturating_add(count as u64);
    }

    fn emit(&mut self, events: &mut Vec<Event>, diagnostic: Diagnostic) {
        if self.diagnostics < self.config.max_diagnostics {
            events.push(Event::Diagnostic(diagnostic));
            self.diagnostics += 1;
        }
    }
}
