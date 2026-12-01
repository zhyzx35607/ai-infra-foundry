use serde::Serialize;
use serde_json::Value;
use std::fmt;

const OPEN: &[u8] = b"<tool_call>";
const CLOSE: &[u8] = b"</tool_call>";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Text { text: String },
    CallStart { id: usize, name: String },
    ArgumentFragment { id: usize, fragment: String },
    CallComplete { id: usize, arguments: Value },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
    pub offset: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum DecoderError {
    Limit { limit: &'static str },
    InvalidEncoding { offset: usize },
    MalformedEnvelope { offset: usize, message: String },
    Truncated { offset: usize, message: String },
    Failed,
}

impl fmt::Display for DecoderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for DecoderError {}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_total_bytes: usize,
    pub max_depth: usize,
    pub max_tools: usize,
    pub max_argument_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_total_bytes: 8 * 1024 * 1024,
            max_depth: 64,
            max_tools: 128,
            max_argument_bytes: 1024 * 1024,
        }
    }
}

/// Wire envelopes are `<tool_call>{"name":"...","arguments":{...}}</tool_call>`.
/// The decoder only retains a possible opening-tag suffix outside a call, and one
/// bounded envelope for strict completion validation. Argument fragments are emitted
/// as they arrive; feed chunk size does not affect their concatenated value.
pub struct Decoder {
    limits: Limits,
    pending: Vec<u8>,
    in_call: bool,
    total: usize,
    calls: usize,
    call_name: Option<String>,
    emitted_argument_bytes: usize,
    failed: bool,
    diagnostics: Vec<Diagnostic>,
}

impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            pending: Vec::new(),
            in_call: false,
            total: 0,
            calls: 0,
            call_name: None,
            emitted_argument_bytes: 0,
            failed: false,
            diagnostics: Vec::new(),
        }
    }
    pub fn buffered_bytes(&self) -> usize {
        self.pending.len()
    }
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Event>, DecoderError> {
        if self.failed {
            return Err(DecoderError::Failed);
        }
        if self
            .total
            .checked_add(bytes.len())
            .filter(|n| *n <= self.limits.max_total_bytes)
            .is_none()
        {
            self.failed = true;
            return Err(DecoderError::Limit {
                limit: "total_bytes",
            });
        }
        self.total += bytes.len();
        let mut events = Vec::new();
        for &byte in bytes {
            self.pending.push(byte);
            if self.in_call {
                if self.pending.len() > self.limits.max_argument_bytes + CLOSE.len() + 256 {
                    self.failed = true;
                    return Err(DecoderError::Limit {
                        limit: "argument_bytes",
                    });
                }
                if self.pending.ends_with(CLOSE) {
                    let content_len = self.pending.len() - CLOSE.len();
                    let raw = self.pending[..content_len].to_vec();
                    self.pending.clear();
                    self.in_call = false;
                    if self.call_name.is_some() {
                        let arg_start = argument_value_start(&raw);
                        if let Some(start) = arg_start {
                            let end = argument_value_end(&raw, start).unwrap_or(raw.len());
                            let from = (start + self.emitted_argument_bytes).min(end);
                            if from < end {
                                if let Ok(fragment) = std::str::from_utf8(&raw[from..end]) {
                                    events.push(Event::ArgumentFragment {
                                        id: self.calls,
                                        fragment: fragment.to_owned(),
                                    });
                                }
                            }
                        }
                    }
                    let (name, args) = self.parse_envelope(&raw)?;
                    let id = self.calls;
                    if self.call_name.is_none() {
                        events.push(Event::CallStart { id, name });
                    }
                    self.call_name = None;
                    let args_text = serde_json::to_string(&args).map_err(|e| {
                        DecoderError::MalformedEnvelope {
                            offset: self.total,
                            message: e.to_string(),
                        }
                    })?;
                    if args_text.len() > self.limits.max_argument_bytes {
                        self.failed = true;
                        return Err(DecoderError::Limit {
                            limit: "argument_bytes",
                        });
                    }
                    if self.emitted_argument_bytes == 0 {
                        events.push(Event::ArgumentFragment {
                            id,
                            fragment: args_text,
                        });
                    }
                    events.push(Event::CallComplete {
                        id,
                        arguments: args,
                    });
                    self.calls += 1;
                    self.emitted_argument_bytes = 0;
                } else if self.call_name.is_none() {
                    if let Some(name) = complete_name(&self.pending) {
                        let id = self.calls;
                        events.push(Event::CallStart {
                            id,
                            name: name.clone(),
                        });
                        self.call_name = Some(name);
                    }
                }
                if self.in_call {
                    if let Some(start) = argument_value_start(&self.pending) {
                        if self
                            .pending
                            .get(start)
                            .is_some_and(|b| *b == b'{' || *b == b'[')
                        {
                            let safe_end = argument_value_end(&self.pending, start)
                                .unwrap_or(self.pending.len());
                            let from = (start + self.emitted_argument_bytes).min(safe_end);
                            if from < safe_end {
                                let mut end = safe_end;
                                while end > from
                                    && std::str::from_utf8(&self.pending[from..end]).is_err()
                                {
                                    end -= 1;
                                }
                                if let Ok(fragment) = std::str::from_utf8(&self.pending[from..end])
                                {
                                    if !fragment.is_empty() {
                                        events.push(Event::ArgumentFragment {
                                            id: self.calls,
                                            fragment: fragment.to_owned(),
                                        });
                                        self.emitted_argument_bytes += fragment.len();
                                    }
                                }
                            }
                        }
                    }
                }
            } else if self.pending.ends_with(OPEN) {
                let prefix_len = self.pending.len() - OPEN.len();
                if prefix_len > 0 {
                    events.push(Event::Text {
                        text: decode(&self.pending[..prefix_len], self.total - self.pending.len())?,
                    });
                }
                self.pending.clear();
                self.in_call = true;
                self.call_name = None;
            } else {
                let keep = suffix_prefix_len(&self.pending, OPEN);
                let emit_len = self.pending.len() - keep;
                if emit_len > 0 {
                    let emitted =
                        decode(&self.pending[..emit_len], self.total - self.pending.len())?;
                    if let Some(Event::Text { text }) = events.last_mut() {
                        text.push_str(&emitted);
                    } else {
                        events.push(Event::Text { text: emitted });
                    }
                    if let Some(Event::Text { text }) = events.last_mut() {
                        text.shrink_to_fit();
                    }
                    self.pending.drain(..emit_len);
                }
            }
            if self.in_call {
                if let Some(depth) = json_depth(&self.pending) {
                    if depth > self.limits.max_depth {
                        self.failed = true;
                        return Err(DecoderError::Limit {
                            limit: "nesting_depth",
                        });
                    }
                }
                if self.pending.len() > self.limits.max_argument_bytes + 256 {
                    self.failed = true;
                    return Err(DecoderError::Limit {
                        limit: "argument_bytes",
                    });
                }
            }
        }
        Ok(events)
    }

    pub fn finish(&mut self) -> Result<Vec<Event>, DecoderError> {
        if self.failed {
            return Err(DecoderError::Failed);
        }
        if self.in_call {
            self.diagnostics.push(Diagnostic {
                kind: "truncated_call".into(),
                message: "stream ended before closing tool-call envelope".into(),
                offset: self.total,
            });
            self.failed = true;
            return Err(DecoderError::Truncated {
                offset: self.total,
                message: "unterminated tool-call envelope".into(),
            });
        }
        if !self.pending.is_empty() {
            let bytes = std::mem::take(&mut self.pending);
            match std::str::from_utf8(&bytes) {
                Ok(text) => Ok(vec![Event::Text { text: text.into() }]),
                Err(error) => {
                    self.diagnostics.push(Diagnostic {
                        kind: "invalid_encoding".into(),
                        message: "invalid UTF-8 in text stream".into(),
                        offset: self.total - bytes.len() + error.valid_up_to(),
                    });
                    self.failed = true;
                    Err(DecoderError::InvalidEncoding {
                        offset: self.total - bytes.len() + error.valid_up_to(),
                    })
                }
            }
        } else {
            Ok(Vec::new())
        }
    }

    fn parse_envelope(&mut self, raw: &[u8]) -> Result<(String, Value), DecoderError> {
        let text = std::str::from_utf8(raw).map_err(|e| DecoderError::InvalidEncoding {
            offset: self.total - raw.len() + e.valid_up_to(),
        })?;
        let value: Value =
            serde_json::from_str(text).map_err(|e| DecoderError::MalformedEnvelope {
                offset: self.total - raw.len() + e.column(),
                message: e.to_string(),
            })?;
        let object = value
            .as_object()
            .ok_or_else(|| DecoderError::MalformedEnvelope {
                offset: self.total - raw.len(),
                message: "envelope must be a JSON object".into(),
            })?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DecoderError::MalformedEnvelope {
                offset: self.total - raw.len(),
                message: "missing non-empty string name".into(),
            })?
            .to_owned();
        let args = object
            .get("arguments")
            .ok_or_else(|| DecoderError::MalformedEnvelope {
                offset: self.total - raw.len(),
                message: "missing arguments".into(),
            })?;
        if !args.is_object() && !args.is_array() {
            return Err(DecoderError::MalformedEnvelope {
                offset: self.total - raw.len(),
                message: "arguments must be an object or array".into(),
            });
        }
        if self.calls >= self.limits.max_tools {
            self.failed = true;
            return Err(DecoderError::Limit {
                limit: "tool_count",
            });
        }
        let arg_bytes = serde_json::to_vec(args).map_err(|e| DecoderError::MalformedEnvelope {
            offset: self.total,
            message: e.to_string(),
        })?;
        if arg_bytes.len() > self.limits.max_argument_bytes {
            self.failed = true;
            return Err(DecoderError::Limit {
                limit: "argument_bytes",
            });
        }
        Ok((name, args.clone()))
    }
}

fn decode(bytes: &[u8], offset: usize) -> Result<String, DecoderError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|e| DecoderError::InvalidEncoding {
            offset: offset + e.valid_up_to(),
        })
}
fn complete_name(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let value: Value = serde_json::from_str(text).ok()?;
    value
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}
fn argument_value_start(bytes: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(bytes).ok()?;
    let key = text.find("\"arguments\"")? + "\"arguments\"".len();
    let colon = text[key..].find(':')? + key + 1;
    let mut start = colon;
    while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    Some(start)
}
fn argument_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut string = false;
    let mut escape = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        if string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                string = false;
            }
        } else if b == b'"' {
            string = true;
        } else if b == b'{' || b == b'[' {
            depth += 1;
        } else if b == b'}' || b == b']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}
fn suffix_prefix_len(bytes: &[u8], pattern: &[u8]) -> usize {
    (1..=bytes.len().min(pattern.len() - 1))
        .rev()
        .find(|n| bytes[bytes.len() - n..] == pattern[..*n])
        .unwrap_or(0)
}
fn json_depth(bytes: &[u8]) -> Option<usize> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut depth = 0usize;
    let mut string = false;
    let mut escape = false;
    for byte in text.bytes() {
        if string {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == b'"' {
                string = false;
            }
        } else if byte == b'"' {
            string = true;
        } else if byte == b'{' || byte == b'[' {
            depth += 1;
        } else if byte == b'}' || byte == b']' {
            depth = depth.saturating_sub(1);
        }
    }
    Some(depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    const STREAM: &[u8] =
        b"hello <tool_call>{\"name\":\"sum\",\"arguments\":{\"a\":1}}</tool_call>!";
    const MULTI_STREAM: &[u8] = b"A<tool_call>{\"name\":\"one\",\"arguments\":{}}</tool_call>B<tool_call>{\"name\":\"two\",\"arguments\":[1]}</tool_call>C";
    fn replay(parts: &[usize]) -> Vec<Event> {
        let mut decoder = Decoder::new(Limits::default());
        let mut out = Vec::new();
        let mut start = 0;
        for &len in parts {
            out.extend(decoder.feed(&STREAM[start..start + len]).unwrap());
            start += len;
        }
        if start < STREAM.len() {
            out.extend(decoder.feed(&STREAM[start..]).unwrap());
        }
        out.extend(decoder.finish().unwrap());
        let mut normalized: Vec<Event> = Vec::new();
        for event in out {
            if let Event::Text { text } = event {
                if let Some(Event::Text { text: previous }) = normalized.last_mut() {
                    previous.push_str(&text);
                } else {
                    normalized.push(Event::Text { text });
                }
            } else {
                normalized.push(event);
            }
        }
        normalized
    }
    fn replay_multi(parts: &[usize]) -> Vec<Event> {
        let mut decoder = Decoder::new(Limits::default());
        let mut out = Vec::new();
        let mut start = 0;
        for &len in parts {
            out.extend(decoder.feed(&MULTI_STREAM[start..start + len]).unwrap());
            start += len;
        }
        if start < MULTI_STREAM.len() {
            out.extend(decoder.feed(&MULTI_STREAM[start..]).unwrap());
        }
        out.extend(decoder.finish().unwrap());
        let mut normalized: Vec<Event> = Vec::new();
        for event in out {
            if let Event::Text { text } = event {
                if let Some(Event::Text { text: previous }) = normalized.last_mut() {
                    previous.push_str(&text);
                } else {
                    normalized.push(Event::Text { text });
                }
            } else {
                normalized.push(event);
            }
        }
        normalized
    }
    #[test]
    fn chunk_boundaries_preserve_events() {
        let expected = replay(&[STREAM.len()]);
        for seed in 1..64 {
            let mut state = seed as u64;
            let mut parts = Vec::new();
            let mut left = STREAM.len();
            while left > 0 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let n = (state as usize % 7 + 1).min(left);
                parts.push(n);
                left -= n;
            }
            assert_eq!(replay(&parts), expected);
        }
        let expected = replay_multi(&[MULTI_STREAM.len()]);
        for seed in 65..128 {
            let mut state = seed as u64;
            let mut parts = Vec::new();
            let mut left = MULTI_STREAM.len();
            while left > 0 {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                let n = (state as usize % 9 + 1).min(left);
                parts.push(n);
                left -= n;
            }
            assert_eq!(replay_multi(&parts), expected);
        }
    }
    #[test]
    fn argument_fragments_are_emitted_before_closing_tag() {
        let mut d = Decoder::new(Limits::default());
        let events = d
            .feed(b"<tool_call>{\"name\":\"x\",\"arguments\":{\"a\":1}}")
            .unwrap();
        let fragments: String = events
            .iter()
            .filter_map(|event| match event {
                Event::ArgumentFragment { fragment, .. } => Some(fragment.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(fragments, "{\"a\":1}");
        assert!(!events
            .iter()
            .any(|event| matches!(event, Event::CallComplete { .. })));
        assert!(d
            .feed(b"</tool_call>")
            .unwrap()
            .iter()
            .any(|event| matches!(event, Event::CallComplete { .. })));
    }
    #[test]
    fn limits_and_truncation_are_bounded() {
        let limits = Limits {
            max_total_bytes: 4,
            ..Limits::default()
        };
        let mut d = Decoder::new(limits);
        assert_eq!(
            d.feed(b"12345"),
            Err(DecoderError::Limit {
                limit: "total_bytes"
            })
        );
        let mut d = Decoder::new(Limits::default());
        d.feed(b"<tool_call>{\"name\":").unwrap();
        assert!(matches!(d.finish(), Err(DecoderError::Truncated { .. })));
        assert!(d.buffered_bytes() < 128);
        let mut d = Decoder::new(Limits {
            max_depth: 2,
            ..Limits::default()
        });
        assert_eq!(
            d.feed(b"<tool_call>{\"name\":\"x\",\"arguments\":{\"a\":{\"b\":{}}}}"),
            Err(DecoderError::Limit {
                limit: "nesting_depth"
            })
        );
        let mut d = Decoder::new(Limits {
            max_tools: 1,
            ..Limits::default()
        });
        assert!(d
            .feed(b"<tool_call>{\"name\":\"x\",\"arguments\":{}}</tool_call>")
            .is_ok());
        assert_eq!(
            d.feed(b"<tool_call>{\"name\":\"y\",\"arguments\":{}}</tool_call>"),
            Err(DecoderError::Limit {
                limit: "tool_count"
            })
        );
    }
}
