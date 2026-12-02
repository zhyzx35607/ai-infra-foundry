use serde::Serialize;
use std::collections::VecDeque;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Value {
    SimpleString(String),
    SimpleError(String),
    Integer(i64),
    Double(String),
    Boolean(bool),
    Null,
    BlobString(Vec<u8>),
    BlobError(Vec<u8>),
    VerbatimString {
        format: String,
        data: Vec<u8>,
    },
    BigNumber(String),
    Array(Vec<Value>),
    Set(Vec<Value>),
    Push(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Attribute {
        attributes: Vec<(Value, Value)>,
        value: Box<Value>,
    },
    StreamedString(Vec<u8>),
    StreamedArray(Vec<Value>),
    StreamedMap(Vec<(Value, Value)>),
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_depth: usize,
    pub max_frame_bytes: usize,
    pub max_aggregate_items: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_frame_bytes: 16 * 1024 * 1024,
            max_aggregate_items: 1_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    Incomplete,
    Invalid(String),
    Limit(String),
}
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Incomplete => write!(f, "incomplete frame"),
            Self::Invalid(s) | Self::Limit(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for DecodeError {}

pub struct Decoder {
    buffer: Vec<u8>,
    limits: Limits,
}
impl Decoder {
    pub fn new(limits: Limits) -> Self {
        Self {
            buffer: Vec::new(),
            limits,
        }
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Value>, DecodeError> {
        let total = self
            .buffer
            .len()
            .checked_add(bytes.len())
            .ok_or_else(|| DecodeError::Limit("buffer length overflow".into()))?;
        if total > self.limits.max_frame_bytes {
            return Err(DecodeError::Limit("frame exceeds byte limit".into()));
        }
        self.buffer.extend_from_slice(bytes);
        let mut result = Vec::new();
        loop {
            match parse(&self.buffer, self.limits) {
                Ok((value, used)) => {
                    result.push(value);
                    self.buffer.drain(..used);
                }
                Err(DecodeError::Incomplete) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(result)
    }
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.buffer.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::Incomplete)
        }
    }
    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }
}

fn line(input: &[u8], start: usize) -> Result<(&[u8], usize), DecodeError> {
    let tail = input.get(start..).ok_or(DecodeError::Incomplete)?;
    let rel = tail
        .windows(2)
        .position(|w| w == b"\r\n")
        .ok_or(DecodeError::Incomplete)?;
    Ok((
        &tail[..rel],
        start
            .checked_add(rel)
            .and_then(|n| n.checked_add(2))
            .ok_or_else(|| DecodeError::Invalid("offset overflow".into()))?,
    ))
}
fn number(bytes: &[u8]) -> Result<i64, DecodeError> {
    std::str::from_utf8(bytes)
        .map_err(|_| DecodeError::Invalid("non-ASCII length".into()))?
        .parse()
        .map_err(|_| DecodeError::Invalid("invalid integer".into()))
}
fn parse(input: &[u8], limits: Limits) -> Result<(Value, usize), DecodeError> {
    parse_at(input, 0, 0, limits)
}
fn parse_at(
    input: &[u8],
    start: usize,
    depth: usize,
    limits: Limits,
) -> Result<(Value, usize), DecodeError> {
    if depth > limits.max_depth {
        return Err(DecodeError::Limit("nesting depth limit exceeded".into()));
    }
    let p = *input.get(start).ok_or(DecodeError::Incomplete)?;
    let (l, end) = line(input, start + 1)?;
    let scalar = |v, e| Ok((v, e));
    match p {
        b'+' => scalar(Value::SimpleString(text(l)?), end),
        b'-' => scalar(Value::SimpleError(text(l)?), end),
        b':' => scalar(Value::Integer(number(l)?), end),
        b',' => {
            let s = text(l)?;
            if s.parse::<f64>().is_err() && !matches!(s.as_str(), "inf" | "-inf" | "nan") {
                return Err(DecodeError::Invalid("invalid double".into()));
            }
            scalar(Value::Double(s), end)
        }
        b'#' => scalar(
            Value::Boolean(match l {
                b"t" => true,
                b"f" => false,
                _ => return Err(DecodeError::Invalid("invalid boolean".into())),
            }),
            end,
        ),
        b'_' => {
            if l.is_empty() {
                scalar(Value::Null, end)
            } else {
                Err(DecodeError::Invalid("null has payload".into()))
            }
        }
        b'(' => {
            let s = text(l)?;
            if s.parse::<i128>().is_err() {
                return Err(DecodeError::Invalid("invalid big number".into()));
            }
            scalar(Value::BigNumber(s), end)
        }
        b'$' | b'!' | b'=' => {
            if l == b"?" && p == b'$' {
                return parse_streamed_string(input, end, limits);
            }
            let n = number(l)?;
            if n < -1 {
                return Err(DecodeError::Invalid("negative blob length".into()));
            }
            if n == -1 {
                return if p == b'$' {
                    scalar(Value::Null, end)
                } else {
                    Err(DecodeError::Invalid(
                        "null length only valid for blob string".into(),
                    ))
                };
            }
            let n = usize::try_from(n)
                .map_err(|_| DecodeError::Limit("blob length overflow".into()))?;
            if n > limits.max_frame_bytes {
                return Err(DecodeError::Limit("blob exceeds byte limit".into()));
            }
            let stop = end
                .checked_add(n)
                .and_then(|v| v.checked_add(2))
                .ok_or_else(|| DecodeError::Invalid("blob offset overflow".into()))?;
            let payload = input.get(end..stop).ok_or(DecodeError::Incomplete)?;
            if payload.get(n..) != Some(&b"\r\n"[..]) {
                return Err(DecodeError::Invalid("blob missing CRLF".into()));
            }
            let v = match p {
                b'$' => Value::BlobString(payload[..n].to_vec()),
                b'!' => Value::BlobError(payload[..n].to_vec()),
                _ => {
                    if n < 4 || payload[3] != b':' {
                        return Err(DecodeError::Invalid("invalid verbatim string".into()));
                    }
                    Value::VerbatimString {
                        format: text(&payload[..3])?,
                        data: payload[4..n].to_vec(),
                    }
                }
            };
            Ok((v, stop))
        }
        b'*' | b'~' | b'>' | b'%' | b'|' => {
            let streamed = l == b"?";
            let count = if streamed {
                0
            } else {
                let n = number(l)?;
                if n < -1 {
                    return Err(DecodeError::Invalid("negative aggregate length".into()));
                } else if n == -1 {
                    return scalar(Value::Null, end);
                } else {
                    usize::try_from(n)
                        .map_err(|_| DecodeError::Limit("aggregate count overflow".into()))?
                }
            };
            if count > limits.max_aggregate_items {
                return Err(DecodeError::Limit("aggregate item limit exceeded".into()));
            }
            let pair = p == b'%' || p == b'|';
            let items = count
                .checked_mul(if pair { 2 } else { 1 })
                .ok_or_else(|| DecodeError::Limit("aggregate count overflow".into()))?;
            let mut pos = end;
            let mut vals =
                Vec::with_capacity(items.min(limits.max_aggregate_items.saturating_mul(2)));
            if streamed {
                loop {
                    if input.get(pos..pos + 3) == Some(&b".\r\n"[..]) {
                        pos += 3;
                        break;
                    }
                    let (v, used) = parse_at(input, pos, depth + 1, limits)?;
                    pos = used;
                    vals.push(v);
                    if vals.len() > limits.max_aggregate_items.saturating_mul(2) {
                        return Err(DecodeError::Limit(
                            "streamed aggregate item limit exceeded".into(),
                        ));
                    }
                }
            } else {
                for _ in 0..items {
                    let (v, used) = parse_at(input, pos, depth + 1, limits)?;
                    vals.push(v);
                    pos = used;
                }
            }
            if pair && vals.len() % 2 != 0 {
                return Err(DecodeError::Invalid("odd aggregate pair count".into()));
            }
            let pairs = || {
                vals.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| (c[0].clone(), c[1].clone()))
                    .collect()
            };
            let v = match p {
                b'*' => {
                    if streamed {
                        Value::StreamedArray(vals)
                    } else {
                        Value::Array(vals)
                    }
                }
                b'~' => Value::Set(vals),
                b'>' => Value::Push(vals),
                b'%' => Value::Map(pairs()),
                _ => {
                    let (attrs, used) = (pairs(), pos);
                    let (value, final_pos) = parse_at(input, used, depth + 1, limits)?;
                    pos = final_pos;
                    Value::Attribute {
                        attributes: attrs,
                        value: Box::new(value),
                    }
                }
            };
            Ok((v, pos))
        }
        _ => Err(DecodeError::Invalid(format!(
            "unknown RESP marker 0x{p:02x}"
        ))),
    }
}
fn parse_streamed_string(
    input: &[u8],
    mut pos: usize,
    limits: Limits,
) -> Result<(Value, usize), DecodeError> {
    let mut out = Vec::new();
    loop {
        if input.get(pos..pos + 4) == Some(&b";0\r\n"[..]) {
            return Ok((Value::StreamedString(out), pos + 4));
        }
        let (l, end) = line(input, pos + 1)?;
        if input.get(pos) != Some(&b';') {
            return Err(DecodeError::Invalid("invalid streamed string chunk".into()));
        }
        let n = usize::try_from(number(l)?)
            .map_err(|_| DecodeError::Invalid("invalid chunk length".into()))?;
        if n == 0 {
            return Err(DecodeError::Invalid(
                "zero chunk must terminate stream".into(),
            ));
        }
        if out
            .len()
            .checked_add(n)
            .filter(|&v| v <= limits.max_frame_bytes)
            .is_none()
        {
            return Err(DecodeError::Limit(
                "streamed string exceeds byte limit".into(),
            ));
        }
        let stop = end
            .checked_add(n)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| DecodeError::Invalid("chunk offset overflow".into()))?;
        let chunk = input.get(end..stop).ok_or(DecodeError::Incomplete)?;
        if chunk.get(n..) != Some(&b"\r\n"[..]) {
            return Err(DecodeError::Invalid("chunk missing CRLF".into()));
        }
        out.extend_from_slice(&chunk[..n]);
        pos = stop;
    }
}
fn text(bytes: &[u8]) -> Result<String, DecodeError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::Invalid("invalid UTF-8 text".into()))
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
}
#[derive(Default)]
pub struct SessionAuditor {
    pending: VecDeque<Value>,
    pub diagnostics: Vec<Diagnostic>,
    pub pushes: Vec<Value>,
}
impl SessionAuditor {
    pub fn observe_request(&mut self, value: Value) {
        self.pending.push_back(value);
    }
    pub fn observe_reply(&mut self, value: Value) {
        if is_push(&value) {
            self.pushes.push(value);
        } else if self.pending.pop_front().is_none() {
            self.diagnostics.push(Diagnostic {
                kind: "unmatched_reply".into(),
                message: "reply has no pending request".into(),
            });
        }
    }
    pub fn finish(&mut self) {
        while self.pending.pop_front().is_some() {
            self.diagnostics.push(Diagnostic {
                kind: "unmatched_request".into(),
                message: "request has no reply".into(),
            });
        }
    }
}
fn is_push(v: &Value) -> bool {
    match v {
        Value::Push(_) => true,
        Value::Attribute { value, .. } => is_push(value),
        _ => false,
    }
}
