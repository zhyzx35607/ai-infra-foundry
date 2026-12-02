use serde::Serialize;
use std::io::{self, Read};

const STARTUP_PROTOCOL: u32 = 196_608;
const SSL_REQUEST: u32 = 80_877_103;
const CANCEL_REQUEST: u32 = 80_877_102;
const GSSENC_REQUEST: u32 = 80_877_104;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_frame_bytes: u32,
    pub max_stream_bytes: u64,
    pub max_messages: usize,
    pub max_retained_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_frame_bytes: 16 * 1024 * 1024, max_stream_bytes: 64 * 1024 * 1024, max_messages: 100_000, max_retained_bytes: 1024 }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub bytes_seen: u64,
    pub bytes_retained_peak: usize,
    pub messages: Vec<Message>,
    pub diagnostics: Vec<Diagnostic>,
    pub final_state: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub index: usize,
    pub offset: u64,
    pub direction: String,
    pub kind: String,
    pub declared_length: u32,
    pub total_size: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub classification: String,
    pub offset: u64,
    pub message: String,
}

#[derive(Debug)]
struct Pending {
    offset: u64,
    direction: String,
    kind: String,
    length: u32,
    received: u64,
    retained: usize,
    prefix: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State { Startup, Authentication, Ready, Query, Terminated }

pub struct Inspector {
    limits: Limits,
    report: Report,
    header: Vec<u8>,
    pending: Option<Pending>,
    offset: u64,
    state: State,
    startup_seen: bool,
    startup_header: bool,
    startup_packet_pending: bool,
    stopped: bool,
}

impl Inspector {
    pub fn new(limits: Limits) -> Self {
        Self { limits, report: Report { schema_version: 1, bytes_seen: 0, bytes_retained_peak: 0, messages: Vec::new(), diagnostics: Vec::new(), final_state: "startup".into() }, header: Vec::with_capacity(5), pending: None, offset: 0, state: State::Startup, startup_seen: false, startup_header: true, startup_packet_pending: false, stopped: false }
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        if self.stopped { return; }
        if self.limits.max_messages == 0 {
            self.diagnostic("message_limit_exceeded", 0, "configured message count limit is zero");
            self.stopped = true;
            return;
        }
        while !bytes.is_empty() && !self.stopped {
            let available = self.limits.max_stream_bytes.saturating_sub(self.offset);
            if available == 0 {
                self.diagnostic("stream_limit_exceeded", self.offset, "configured stream byte limit reached");
                self.stopped = true;
                break;
            }
            let n = bytes.len().min(available.min(usize::MAX as u64) as usize);
            let mut input = &bytes[..n];
            while !input.is_empty() && !self.stopped {
                if let Some(p) = self.pending.as_mut() {
                    if p.kind == "startup" { self.startup_header = false; }
                    let take = (p.length as u64 - p.received).min(input.len() as u64) as usize;
                    if p.kind == "startup" && self.startup_packet_pending { p.prefix.extend_from_slice(&input[..take.min(8usize.saturating_sub(p.prefix.len()))]); }
                    if p.kind != "startup" { p.retained = p.retained.saturating_add(take.min(self.limits.max_retained_bytes.saturating_sub(p.retained))); }
                    p.received += take as u64;
                    self.offset += take as u64;
                    input = &input[take..];
                    if p.received == p.length as u64 { self.complete_pending(); }
                    continue;
                }
                let header_size = if self.startup_header { 4 } else { 5 };
                let take = (header_size - self.header.len()).min(input.len());
                self.header.extend_from_slice(&input[..take]);
                self.offset += take as u64;
                input = &input[take..];
                if self.header.len() == header_size { self.parse_header(header_size); }
            }
            bytes = &bytes[n..];
            if n == 0 { break; }
        }
        self.report.bytes_seen = self.offset;
        self.report.bytes_retained_peak = self.report.bytes_retained_peak.max(self.header.len() + self.pending.as_ref().map_or(0, |p| p.retained));
    }

    fn parse_header(&mut self, header_size: usize) {
        let offset = self.offset - header_size as u64;
        if self.startup_header {
            let length = u32::from_be_bytes(self.header[..4].try_into().expect("four-byte header"));
            self.header.clear();
            self.startup_header = false;
            self.startup_packet_pending = true;
            self.pending = Some(Pending { offset, direction: "frontend".into(), kind: "startup".into(), length: length.saturating_sub(4), received: 0, retained: 0, prefix: Vec::new() });
            if length < 8 { self.invalid_length(offset, "startup packet length must be at least 8", length); return; }
            if length > self.limits.max_frame_bytes { self.oversize(offset, length); return; }
            if length == 8 { self.complete_pending(); }
            return;
        }
        let (direction, kind, length, body_length) = {
            let tag = self.header[0];
            let length = u32::from_be_bytes(self.header[1..5].try_into().expect("four-byte length"));
            self.header.clear();
            let kind = message_kind(tag).to_string();
            let direction = match tag { b'Q' | b'P' | b'B' | b'D' | b'X' | b's' | b'c' | b'e' => "frontend", _ => "backend" };
            (direction.to_string(), kind, length, length.saturating_sub(4))
        };
        self.startup_packet_pending = false;
        if length < 4 {
            self.invalid_length(offset, "typed message length must include its four-byte length field", length);
            return;
        }
        if length > self.limits.max_frame_bytes { self.oversize(offset, length); return; }
        self.pending = Some(Pending { offset, direction, kind, length: body_length, received: 0, retained: 0, prefix: Vec::new() });
        if body_length == 0 { self.complete_pending(); }
    }

    fn invalid_length(&mut self, offset: u64, text: &str, length: u32) {
        self.diagnostic("invalid_length", offset, format!("{text}: {length}"));
        self.stopped = true;
    }
    fn oversize(&mut self, offset: u64, length: u32) {
        self.diagnostic("frame_limit_exceeded", offset, format!("declared length {length} exceeds limit {}", self.limits.max_frame_bytes));
        self.stopped = true;
    }
    fn diagnostic(&mut self, class: &str, offset: u64, message: impl Into<String>) {
        self.report.diagnostics.push(Diagnostic { classification: class.into(), offset, message: message.into() });
    }

    fn complete_pending(&mut self) {
        let p = self.pending.take().expect("completed message");
        if self.report.messages.len() >= self.limits.max_messages {
            self.diagnostic("message_limit_exceeded", p.offset, "configured message count limit reached");
            self.stopped = true;
            return;
        }
        let startup_code = if p.kind == "startup" && p.prefix.len() >= 4 { Some(u32::from_be_bytes(p.prefix[..4].try_into().expect("startup code"))) } else { None };
        self.report.messages.push(Message { index: self.report.messages.len(), offset: p.offset, direction: p.direction, kind: p.kind.clone(), declared_length: p.length.saturating_add(4), total_size: p.length as u64 + 4, status: "complete".into() });
        if p.kind == "startup" {
            self.startup_packet_pending = false;
            self.startup_header = false;
            if let Some(code) = startup_code {
                match code {
                    STARTUP_PROTOCOL => self.state = State::Authentication,
                    SSL_REQUEST | GSSENC_REQUEST | CANCEL_REQUEST => self.state = State::Startup,
                    _ => { self.diagnostic("unsupported_startup_code", p.offset, format!("startup code {code} is not recognized")); self.state = State::Authentication; }
                }
            } else {
                self.state = State::Authentication;
            }
            self.startup_seen = true;
            self.startup_header = false;
            self.report.final_state = state_name(self.state).into();
            return;
        }
        if p.kind == "startup" { self.startup_header = false; self.state = State::Authentication; self.report.final_state = state_name(self.state).into(); return; }
        self.transition(&p.kind, &p.prefix, p.offset);
        self.report.final_state = state_name(self.state).into();
    }

    fn transition(&mut self, kind: &str, body: &[u8], offset: u64) {
        let violation = match (self.state, kind) {
            (State::Authentication, "authentication_ok") => { self.state = State::Ready; None }
            (State::Authentication, "authentication_request" | "backend_key" | "parameter_status" | "error_response" | "notice_response" | "ready_for_query") => None,
            (State::Ready, "query") => { self.state = State::Query; None }
            (State::Ready, "parse" | "bind" | "describe" | "execute" | "close" | "sync" | "terminate") => {
                if kind == "terminate" { self.state = State::Terminated; }
                None
            }
            (State::Query, "command_complete" | "data_row" | "row_description" | "empty_query") => None,
            (State::Query, "ready_for_query") => { self.state = State::Ready; None }
            (State::Query, "error_response") => None,
            (State::Terminated, _) => Some("message received after termination"),
            (State::Startup, _) => Some("typed message received before startup completed"),
            (State::Authentication, "query" | "parse" | "bind" | "execute") => Some("frontend operation received before authentication completed"),
            (_, "unknown") => Some("unrecognized protocol message type"),
            _ => None,
        };
        if let Some(message) = violation { self.diagnostic("protocol_state_violation", offset, message); }
        if kind == "authentication_request" && body.len() >= 4 {
            let method = u32::from_be_bytes(body[..4].try_into().expect("authentication method"));
            if method == 0 { self.state = State::Ready; }
        }
    }

    pub fn finish(mut self) -> Report {
        if let Some(p) = self.pending.take() {
            self.report.messages.push(Message { index: self.report.messages.len(), offset: p.offset, direction: p.direction, kind: p.kind, declared_length: p.length.saturating_add(4), total_size: p.length as u64 + 4, status: "truncated_body".into() });
            self.diagnostic("truncated_frame", p.offset, format!("received {} of {} body bytes", p.received, p.length));
        } else if !self.header.is_empty() {
            self.diagnostic("truncated_header", self.offset - self.header.len() as u64, format!("received {} of 5 header bytes", self.header.len()));
        }
        self.report.bytes_seen = self.offset;
        self.report.final_state = state_name(self.state).into();
        self.report
    }
}

fn state_name(state: State) -> &'static str {
    match state { State::Startup => "startup", State::Authentication => "authentication", State::Ready => "ready", State::Query => "query", State::Terminated => "terminated" }
}

fn message_kind(tag: u8) -> &'static str {
    match tag {
        b'R' => "authentication_request", b'K' => "backend_key", b'S' => "parameter_status", b'E' => "error_response", b'N' => "notice_response", b'Z' => "ready_for_query",
        b'Q' => "query", b'P' => "parse", b'B' => "bind", b'D' => "describe", b'X' => "terminate", b'C' => "command_complete", b'T' => "row_description", b'd' => "data_row", b'I' => "empty_query", b's' => "sync", b'c' => "close", b'e' => "execute", _ => "unknown",
    }
}

pub fn inspect<R: Read>(mut reader: R, limits: Limits) -> io::Result<Report> {
    let mut inspector = Inspector::new(limits);
    let mut buffer = [0u8; 8192];
    loop { let n = reader.read(&mut buffer)?; if n == 0 { break; } inspector.feed(&buffer[..n]); }
    Ok(inspector.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn typed(tag: u8, body: &[u8]) -> Vec<u8> { let mut v = vec![tag]; v.extend_from_slice(&((body.len() + 4) as u32).to_be_bytes()); v.extend_from_slice(body); v }
    fn startup() -> Vec<u8> { let mut v = vec![0, 0, 0, 8]; v.extend_from_slice(&STARTUP_PROTOCOL.to_be_bytes()); v }
    #[test]
    fn reconstructs_fragmented_startup_auth_query_and_termination() {
        let mut bytes = startup(); bytes.extend(typed(b'R', &[0, 0, 0, 0])); bytes.extend(typed(b'Z', b"I")); bytes.extend(typed(b'Q', b"select 1\0")); bytes.extend(typed(b'C', b"SELECT 1\0")); bytes.extend(typed(b'Z', b"I")); bytes.extend(typed(b'X', &[]));
        let mut parser = Inspector::new(Limits::default()); for chunk in bytes.chunks(3) { parser.feed(chunk); }
        let report = parser.finish(); assert_eq!(report.messages.len(), 7, "messages={:?} diagnostics={:?}", report.messages, report.diagnostics); assert_eq!(report.final_state, "terminated"); assert!(report.diagnostics.is_empty());
    }
    #[test]
    fn diagnoses_bad_lengths_truncation_and_state_violations_with_limits() {
        let mut parser = Inspector::new(Limits { max_frame_bytes: 64, max_stream_bytes: 128, max_messages: 2, max_retained_bytes: 8 });
        parser.feed(&typed(b'Q', b"x")); parser.feed(&[b'Z', 0, 0, 0, 4]); parser.feed(&typed(b'X', &[])); parser.feed(&[0, 0, 0, 20]);
        let report = parser.finish(); assert!(report.diagnostics.iter().any(|d| d.classification == "protocol_state_violation")); assert!(report.diagnostics.iter().any(|d| d.classification == "message_limit_exceeded")); assert!(report.bytes_retained_peak <= 13);
        let mut parser = Inspector::new(Limits::default()); parser.feed(&[b'Q', 0, 0]); let report = parser.finish(); assert_eq!(report.diagnostics[0].classification, "truncated_header");
        let mut parser = Inspector::new(Limits::default()); parser.feed(&[b'Q', 0, 0, 0, 3]); let report = parser.finish(); assert_eq!(report.diagnostics[0].classification, "invalid_length");
    }
}
