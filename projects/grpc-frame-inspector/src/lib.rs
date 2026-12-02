use serde::Serialize;
use std::io::{self, Read};

const HEADER_LEN: usize = 5;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_frame_bytes: u32,
    pub max_stream_bytes: u64,
    pub max_retained_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_frame_bytes: 16 * 1024 * 1024, max_stream_bytes: 1 << 30, max_retained_bytes: 64 * 1024 }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub bytes_seen: u64,
    pub bytes_retained_peak: usize,
    pub frames: Vec<FrameDiagnostic>,
    pub errors: Vec<Diagnostic>,
    pub truncation: Option<Truncation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameDiagnostic {
    pub index: u64,
    pub offset: u64,
    pub header_size: u8,
    pub compressed: bool,
    pub declared_length: u32,
    pub total_size: u64,
    pub body_retained: usize,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub classification: String,
    pub offset: u64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Truncation {
    pub classification: String,
    pub frame_offset: u64,
    pub boundary_offset: u64,
    pub expected_bytes: u64,
    pub received_bytes: u64,
}

#[derive(Debug)]
struct Pending { offset: u64, flag: u8, length: u32, received: u64, retained: usize }

#[derive(Debug)]
pub struct Inspector {
    limits: Limits,
    report: Report,
    header: Vec<u8>,
    pending: Option<Pending>,
    offset: u64,
    stopped: bool,
}

impl Inspector {
    pub fn new(limits: Limits) -> Self {
        Self { limits, report: Report { schema_version: 1, bytes_seen: 0, bytes_retained_peak: 0, frames: Vec::new(), errors: Vec::new(), truncation: None }, header: Vec::with_capacity(HEADER_LEN), pending: None, offset: 0, stopped: false }
    }

    pub fn feed(&mut self, mut bytes: &[u8]) {
        if self.stopped { return; }
        let original_len = bytes.len();
        while !bytes.is_empty() && !self.stopped {
            if self.offset >= self.limits.max_stream_bytes {
                self.report.errors.push(Diagnostic { classification: "stream_limit_exceeded".into(), offset: self.offset, message: "configured stream byte limit reached".into() });
                self.stopped = true;
                break;
            }
            let allowance = (self.limits.max_stream_bytes - self.offset).min(bytes.len() as u64) as usize;
            let mut input = &bytes[..allowance];
            while !input.is_empty() {
                if let Some(p) = self.pending.as_mut() {
                    let remaining = (p.length as u64).saturating_sub(p.received);
                    let n = (remaining.min(input.len() as u64)) as usize;
                    p.received += n as u64;
                    p.retained = p.retained.saturating_add(n.min(self.limits.max_retained_bytes.saturating_sub(p.retained)));
                    self.offset += n as u64;
                    input = &input[n..];
                    if p.received == p.length as u64 {
                        let p = self.pending.take().expect("pending frame");
                        self.report.frames.push(FrameDiagnostic { index: self.report.frames.len() as u64, offset: p.offset, header_size: HEADER_LEN as u8, compressed: p.flag == 1, declared_length: p.length, total_size: HEADER_LEN as u64 + p.length as u64, body_retained: p.retained, status: "complete".into() });
                    }
                    continue;
                }
                let n = (HEADER_LEN - self.header.len()).min(input.len());
                self.header.extend_from_slice(&input[..n]);
                self.offset += n as u64;
                input = &input[n..];
                if self.header.len() == HEADER_LEN {
                    let start = self.offset - HEADER_LEN as u64;
                    let flag = self.header[0];
                    let length = u32::from_be_bytes([self.header[1], self.header[2], self.header[3], self.header[4]]);
                    self.header.clear();
                    if flag > 1 {
                        self.report.errors.push(Diagnostic { classification: "invalid_compression_flag".into(), offset: start, message: format!("compression flag {flag} is invalid; expected 0 or 1") });
                        self.report.frames.push(FrameDiagnostic { index: self.report.frames.len() as u64, offset: start, header_size: HEADER_LEN as u8, compressed: false, declared_length: length, total_size: HEADER_LEN as u64 + length as u64, body_retained: 0, status: "invalid_compression_flag".into() });
                        self.stopped = true;
                    } else if length > self.limits.max_frame_bytes {
                        self.report.errors.push(Diagnostic { classification: "frame_limit_exceeded".into(), offset: start, message: format!("declared body length {length} exceeds limit {}", self.limits.max_frame_bytes) });
                        self.report.frames.push(FrameDiagnostic { index: self.report.frames.len() as u64, offset: start, header_size: HEADER_LEN as u8, compressed: flag == 1, declared_length: length, total_size: HEADER_LEN as u64 + length as u64, body_retained: 0, status: "frame_limit_exceeded".into() });
                        self.stopped = true;
                    } else if length == 0 {
                        self.report.frames.push(FrameDiagnostic { index: self.report.frames.len() as u64, offset: start, header_size: HEADER_LEN as u8, compressed: flag == 1, declared_length: length, total_size: HEADER_LEN as u64, body_retained: 0, status: "complete".into() });
                    } else {
                        self.pending = Some(Pending { offset: start, flag, length, received: 0, retained: 0 });
                    }
                }
            }
            bytes = &bytes[allowance..];
            self.report.bytes_seen = self.offset;
            self.report.bytes_retained_peak = self.report.bytes_retained_peak.max(self.header.len().min(HEADER_LEN) + self.pending.as_ref().map_or(0, |p| p.retained));
            if allowance == 0 { break; }
        }
        if !self.stopped && self.offset == self.limits.max_stream_bytes && original_len as u64 > self.limits.max_stream_bytes.saturating_sub(self.offset.saturating_sub(original_len as u64)) {
            self.report.errors.push(Diagnostic { classification: "stream_limit_exceeded".into(), offset: self.offset, message: "configured stream byte limit reached".into() });
            self.stopped = true;
        }
    }

    pub fn finish(mut self) -> Report {
        if let Some(p) = self.pending {
            self.report.truncation = Some(Truncation { classification: "truncated_body".into(), frame_offset: p.offset, boundary_offset: self.offset, expected_bytes: p.length as u64, received_bytes: p.received });
            self.report.frames.push(FrameDiagnostic { index: self.report.frames.len() as u64, offset: p.offset, header_size: HEADER_LEN as u8, compressed: p.flag == 1, declared_length: p.length, total_size: HEADER_LEN as u64 + p.length as u64, body_retained: p.retained, status: "truncated_body".into() });
        } else if !self.header.is_empty() {
            self.report.truncation = Some(Truncation { classification: "truncated_header".into(), frame_offset: self.offset - self.header.len() as u64, boundary_offset: self.offset, expected_bytes: HEADER_LEN as u64, received_bytes: self.header.len() as u64 });
        }
        self.report
    }
}

pub fn inspect<R: Read>(mut reader: R, limits: Limits) -> io::Result<Report> {
    let mut inspector = Inspector::new(limits);
    let mut buf = [0u8; 8192];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 { break; }
        inspector.feed(&buf[..n]);
    }
    Ok(inspector.finish())
}

pub fn synthetic_frame(compressed: bool, payload: &[u8]) -> io::Result<Vec<u8>> {
    let length = u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "payload exceeds gRPC frame length field"))?;
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(u8::from(compressed));
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_concatenated_and_truncated_frames_keep_offsets_bounded() {
        let mut data = synthetic_frame(false, b"abc").unwrap();
        data.extend(synthetic_frame(true, b"123456789").unwrap());
        data.extend_from_slice(&[0, 0, 0, 0, 4, 1, 2]);
        let mut parser = Inspector::new(Limits { max_frame_bytes: 32, max_stream_bytes: 128, max_retained_bytes: 2 });
        for chunk in data.chunks(2) { parser.feed(chunk); }
        let report = parser.finish();
        assert_eq!(report.frames[0].offset, 0);
        assert_eq!(report.frames[1].offset, 8);
        assert_eq!(report.frames[1].body_retained, 2);
        assert_eq!(report.truncation.unwrap().boundary_offset, 29);
        assert!(report.bytes_retained_peak <= 7);
    }

    #[test]
    fn classifies_invalid_flag_oversize_and_split_header() {
        let mut p = Inspector::new(Limits { max_frame_bytes: 8, max_stream_bytes: 64, max_retained_bytes: 4 });
        p.feed(&[0, 0, 0]); p.feed(&[0, 0]); p.feed(&[0, 0, 3]); p.feed(&[0, 0, 0, 9]);
        let r = p.finish();
        assert_eq!(r.frames[0].offset, 0);
        assert_eq!(r.frames[0].status, "complete");
        assert_eq!(r.errors[0].classification, "frame_limit_exceeded");
        assert_eq!(r.errors[0].offset, 5);
    }
}
