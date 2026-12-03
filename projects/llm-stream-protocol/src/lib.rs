use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, Debug)]
pub struct Limits { pub max_line_bytes: usize, pub max_event_bytes: usize, pub max_buffer_bytes: usize }
impl Default for Limits { fn default() -> Self { Self { max_line_bytes: 64 * 1024, max_event_bytes: 1024 * 1024, max_buffer_bytes: 2 * 1024 * 1024 } } }

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic { pub offset: u64, pub message: String }
impl fmt::Display for Diagnostic { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "byte {}: {}", self.offset, self.message) } }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame { pub data: Vec<u8>, pub event: Option<String>, pub id: Option<String>, pub retry: Option<u64> }

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind { Content { text: String, fields: Map<String, Value> }, ToolCall { delta: Value, fields: Map<String, Value> }, Usage { usage: Value, fields: Map<String, Value> }, Finish { reason: Option<String>, fields: Map<String, Value> }, Heartbeat, Error { error: Value, fields: Map<String, Value> }, Unknown { fields: Map<String, Value> } }
#[derive(Clone, Debug, PartialEq)]
pub struct DecodedEvent { pub kind: EventKind, pub event_name: Option<String>, pub id: Option<String>, pub offset: u64 }

pub struct SseDecoder { limits: Limits, pending: Vec<u8>, event: Frame, offset: u64, event_offset: u64, saw_cr: bool, finished: bool, terminal: bool, pub diagnostics: Vec<Diagnostic> }
impl SseDecoder {
    pub fn new(limits: Limits) -> Self { Self { limits, pending: Vec::new(), event: Frame::default(), offset: 0, event_offset: 0, saw_cr: false, finished: false, terminal: false, diagnostics: Vec::new() } }
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Frame> {
        let mut frames = Vec::new();
        for &byte in bytes {
            if self.pending.len() >= self.limits.max_buffer_bytes { self.diagnostics.push(Diagnostic { offset: self.offset, message: "total buffer limit exceeded".into() }); self.pending.clear(); self.event = Frame::default(); }
            self.pending.push(byte); self.offset += 1;
            if byte == b'\n' || byte == b'\r' {
                let is_cr = byte == b'\r';
                let line = std::mem::take(&mut self.pending);
                let body = &line[..line.len() - 1];
                self.process_line(body, &mut frames);
                self.saw_cr = is_cr;
                self.event_offset = self.offset;
            } else { self.saw_cr = false; if self.pending.len() > self.limits.max_line_bytes { self.diagnostics.push(Diagnostic { offset: self.offset - self.pending.len() as u64, message: "line size limit exceeded".into() }); self.pending.clear(); self.event = Frame::default(); } }
        }
        frames
    }
    fn process_line(&mut self, raw: &[u8], frames: &mut Vec<Frame>) {
        let line = match std::str::from_utf8(raw) { Ok(s) => s, Err(e) => { self.diagnostics.push(Diagnostic { offset: self.offset - raw.len() as u64 - 1 + e.valid_up_to() as u64, message: "invalid UTF-8 in SSE field".into() }); return; } };
        if line.is_empty() { if !self.event.data.is_empty() || self.event.event.is_some() || self.event.id.is_some() { frames.push(std::mem::take(&mut self.event)); } self.event_offset = self.offset; return; }
        if line.starts_with(':') { return; }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => { if !self.event.data.is_empty() { self.event.data.push(b'\n'); } self.event.data.extend_from_slice(value.as_bytes()); },
            "event" => self.event.event = Some(value.to_owned()),
            "id" if !value.contains('\0') => self.event.id = Some(value.to_owned()),
            "retry" => if let Ok(n) = value.parse() { self.event.retry = Some(n); },
            _ => {}
        }
        if self.event.data.len() > self.limits.max_event_bytes { self.diagnostics.push(Diagnostic { offset: self.event_offset, message: "event size limit exceeded".into() }); self.event = Frame::default(); }
    }
    pub fn finish(&mut self) -> Vec<Frame> {
        if self.finished { return Vec::new(); }
        self.finished = true;
        if !self.pending.is_empty() { let line = std::mem::take(&mut self.pending); self.process_line(&line, &mut Vec::new()); }
        if !self.event.data.is_empty() || self.event.event.is_some() || self.event.id.is_some() { self.diagnostics.push(Diagnostic { offset: self.event_offset, message: "truncated stream: event missing final blank line".into() }); }
        Vec::new()
    }
    pub fn terminal_seen(&self) -> bool { self.terminal }
    pub fn mark_terminal(&mut self) { if self.terminal { self.diagnostics.push(Diagnostic { offset: self.offset, message: "duplicate terminal event".into() }); } else { self.terminal = true; } }
}

pub fn decode_frame(frame: Frame, offset: u64) -> Result<DecodedEvent, Diagnostic> {
    let data = std::str::from_utf8(&frame.data).map_err(|e| Diagnostic { offset: offset + e.valid_up_to() as u64, message: "invalid UTF-8 in event data".into() })?;
    if data.is_empty() { return Ok(DecodedEvent { kind: EventKind::Heartbeat, event_name: frame.event, id: frame.id, offset }); }
    if data == "[DONE]" { return Ok(DecodedEvent { kind: EventKind::Finish { reason: Some("stop".into()), fields: Map::new() }, event_name: frame.event, id: frame.id, offset }); }
    let mut value: Value = serde_json::from_str(data).map_err(|e| Diagnostic { offset: offset + e.column().saturating_sub(1) as u64, message: format!("malformed JSON payload: {e}") })?;
    let mut fields = value.as_object_mut().map(std::mem::take).unwrap_or_default();
    let kind = if fields.contains_key("error") { EventKind::Error { error: fields.remove("error").unwrap_or(Value::Null), fields } }
    else if let Some(usage) = fields.remove("usage") { EventKind::Usage { usage, fields } }
    else if fields.contains_key("choices") { classify_choice(&mut fields) }
    else { EventKind::Unknown { fields } };
    Ok(DecodedEvent { kind, event_name: frame.event, id: frame.id, offset })
}
fn classify_choice(fields: &mut Map<String, Value>) -> EventKind {
    let choices = fields.get_mut("choices").and_then(Value::as_array_mut);
    let Some(choice) = choices.and_then(|c| c.first_mut()).and_then(Value::as_object_mut) else { return EventKind::Unknown { fields: std::mem::take(fields) }; };
    if let Some(reason) = choice.remove("finish_reason").filter(|v| !v.is_null()) { return EventKind::Finish { reason: reason.as_str().map(str::to_owned), fields: std::mem::take(fields) }; }
    let delta = choice.get_mut("delta").and_then(Value::as_object_mut);
    if let Some(delta) = delta {
        if let Some(tool_calls) = delta.remove("tool_calls") { return EventKind::ToolCall { delta: tool_calls, fields: std::mem::take(fields) }; }
        if let Some(content) = delta.remove("content").and_then(|v| v.as_str().map(str::to_owned)) { return EventKind::Content { text: content, fields: std::mem::take(fields) }; }
    }
    EventKind::Unknown { fields: std::mem::take(fields) }
}

#[derive(Default, Debug, Serialize)]
pub struct Replay { pub counts: BTreeMap<String, usize>, pub terminated: bool, pub diagnostics: Vec<Diagnostic> }
pub fn replay_chunks(input: &[u8], chunk_size: usize, limits: Limits) -> Replay {
    let mut parser = SseDecoder::new(limits); let mut replay = Replay::default(); let mut decoder_offset = 0;
    for chunk in input.chunks(chunk_size.max(1)) { for frame in parser.push(chunk) { match decode_frame(frame, decoder_offset) { Ok(event) => { let label = match event.kind { EventKind::Content { .. } => "content", EventKind::ToolCall { .. } => "tool_call", EventKind::Usage { .. } => "usage", EventKind::Finish { .. } => { parser.mark_terminal(); replay.terminated = true; "finish" }, EventKind::Heartbeat => "heartbeat", EventKind::Error { .. } => "error", EventKind::Unknown { .. } => "unknown" }; *replay.counts.entry(label.into()).or_default() += 1; }, Err(e) => replay.diagnostics.push(e) } decoder_offset += 1; } }
    parser.finish(); replay.diagnostics.extend(parser.diagnostics); replay
}

#[cfg(test)]
mod tests {
    use super::*;
    const CAPTURE: &[u8] = b": ping\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"h\xe2\x82\xac\"},\"x\":1}]}\r\n\r\ndata: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n";
    #[test] fn parses_capture_at_every_byte_split() { for split in 0..=CAPTURE.len() { let mut p = SseDecoder::new(Limits::default()); let mut frames = p.push(&CAPTURE[..split]); frames.extend(p.push(&CAPTURE[split..])); p.finish(); assert_eq!(frames.len(), 2, "split {split}"); assert!(p.diagnostics.is_empty(), "split {split}: {:?}", p.diagnostics); } }
    #[test] fn decodes_content_usage_and_finish_with_unknown_fields() { let frame = Frame { data: br#"{"choices":[{"delta":{"content":"hi"}}],"trace":"x"}"#.to_vec(), ..Frame::default() }; let event = decode_frame(frame, 0).unwrap(); assert!(matches!(event.kind, EventKind::Content { text, fields } if text == "hi" && fields.contains_key("trace"))); }
    #[test] fn reports_malformed_and_truncated_streams() { assert!(decode_frame(Frame { data: b"{".to_vec(), ..Frame::default() }, 9).unwrap_err().message.contains("malformed JSON")); let mut p = SseDecoder::new(Limits::default()); p.push(b"data: {}\n"); p.finish(); assert!(p.diagnostics.iter().any(|d| d.message.contains("truncated"))); }
    #[test] fn replay_fixture_split_each_byte() { for n in 1..=CAPTURE.len() { let result = replay_chunks(CAPTURE, n, Limits::default()); assert!(result.terminated); assert!(result.diagnostics.is_empty(), "chunk {n}: {:?}", result.diagnostics); } }
    #[test] fn replay_reports_duplicate_terminal_events() { let result = replay_chunks(b"data: [DONE]\n\ndata: [DONE]\n\n", 3, Limits::default()); assert_eq!(result.counts["finish"], 2); assert_eq!(result.diagnostics.iter().filter(|d| d.message == "duplicate terminal event").count(), 1); }
}
