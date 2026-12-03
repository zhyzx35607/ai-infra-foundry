use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

const MAX_SAFE_DEPTH: usize = 256;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_collection_len: usize,
    pub max_items: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 20,
            max_depth: 64,
            max_collection_len: 100_000,
            max_items: 200_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(BTreeMap<String, Value>),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: &'static str,
    pub offset: usize,
    pub message: String,
}
#[derive(Debug)]
pub enum Error {
    Invalid(Diagnostic),
    Limit(Diagnostic),
    Unsupported(Diagnostic),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let d = match self {
            Self::Invalid(d) | Self::Limit(d) | Self::Unsupported(d) => d,
        };
        write!(f, "{} at byte {}: {}", d.kind, d.offset, d.message)
    }
}
impl std::error::Error for Error {}

pub struct Canonical {
    pub bytes: Vec<u8>,
    pub sha256: String,
}
pub fn canonicalize(input: &[u8], limits: Limits) -> Result<Canonical, Error> {
    if input.len() > limits.max_bytes {
        return Err(limit(
            "byte_limit",
            limits.max_bytes,
            "input exceeds byte limit",
        ));
    }
    let mut p = Parser {
        input,
        pos: 0,
        items: 0,
        limits,
    };
    let value = p.value(0)?;
    p.ws();
    if p.pos != input.len() {
        return Err(invalid(
            "trailing_data",
            p.pos,
            "unexpected bytes after JSON value",
        ));
    }
    let mut bytes = Vec::new();
    encode(&value, &mut bytes);
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    Ok(Canonical { bytes, sha256 })
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
    items: usize,
    limits: Limits,
}
impl Parser<'_> {
    fn ws(&mut self) {
        while matches!(self.input.get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        self.ws();
        if depth > self.limits.max_depth || depth > MAX_SAFE_DEPTH {
            return Err(limit("depth_limit", self.pos, "nesting depth exceeded"));
        }
        self.items += 1;
        if self.items > self.limits.max_items {
            return Err(limit("item_limit", self.pos, "item count exceeded"));
        }
        let start = self.pos;
        match self.input.get(self.pos).copied() {
            Some(b'n') => {
                self.keyword(b"null")?;
                Ok(Value::Null)
            }
            Some(b't') => {
                self.keyword(b"true")?;
                Ok(Value::Bool(true))
            }
            Some(b'f') => {
                self.keyword(b"false")?;
                Ok(Value::Bool(false))
            }
            Some(b'"') => self.string().map(Value::String),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'+' | b'.') => Err(invalid(
                "invalid_number",
                start,
                "JSON numbers cannot start with '+' or '.'",
            )),
            Some(_) => Err(invalid("invalid_json", start, "unexpected token")),
            None => Err(invalid("invalid_json", start, "expected a value")),
        }
    }
    fn keyword(&mut self, s: &[u8]) -> Result<(), Error> {
        if self.input.get(self.pos..self.pos + s.len()) == Some(s) {
            self.pos += s.len();
            Ok(())
        } else {
            Err(invalid("invalid_json", self.pos, "malformed literal"))
        }
    }
    fn string(&mut self) -> Result<String, Error> {
        let start = self.pos;
        self.pos += 1;
        let mut escaped = false;
        while let Some(&b) = self.input.get(self.pos) {
            self.pos += 1;
            if escaped {
                escaped = false;
                continue;
            }
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                let raw = std::str::from_utf8(&self.input[start..self.pos])
                    .map_err(|_| invalid("invalid_utf8", start, "string is not UTF-8"))?;
                return serde_json::from_str(raw)
                    .map_err(|e| invalid("invalid_string", start, e.to_string()));
            } else if b < 0x20 {
                return Err(invalid(
                    "invalid_string",
                    self.pos - 1,
                    "unescaped control character",
                ));
            }
        }
        Err(invalid("invalid_string", start, "unterminated string"))
    }
    fn array(&mut self, depth: usize) -> Result<Value, Error> {
        self.pos += 1;
        self.ws();
        let mut values = Vec::new();
        if self.take(b']') {
            return Ok(Value::Array(values));
        }
        loop {
            if values.len() >= self.limits.max_collection_len {
                return Err(limit("collection_limit", self.pos, "array is too large"));
            }
            values.push(self.value(depth + 1)?);
            self.ws();
            if self.take(b']') {
                break;
            }
            if !self.take(b',') {
                return Err(invalid("invalid_json", self.pos, "expected ',' or ']'"));
            }
        }
        Ok(Value::Array(values))
    }
    fn object(&mut self, depth: usize) -> Result<Value, Error> {
        self.pos += 1;
        self.ws();
        let mut values = BTreeMap::new();
        if self.take(b'}') {
            return Ok(Value::Object(values));
        }
        loop {
            if values.len() >= self.limits.max_collection_len {
                return Err(limit("collection_limit", self.pos, "object is too large"));
            }
            if self.input.get(self.pos) != Some(&b'"') {
                return Err(invalid(
                    "invalid_json",
                    self.pos,
                    "object key must be a string",
                ));
            }
            let offset = self.pos;
            let key = self.string()?;
            self.ws();
            if !self.take(b':') {
                return Err(invalid("invalid_json", self.pos, "expected ':'"));
            }
            let value = self.value(depth + 1)?;
            if values.insert(key.clone(), value).is_some() {
                return Err(invalid(
                    "duplicate_key",
                    offset,
                    format!("duplicate object key {key:?}"),
                ));
            }
            self.ws();
            if self.take(b'}') {
                break;
            }
            if !self.take(b',') {
                return Err(invalid("invalid_json", self.pos, "expected ',' or '}'"));
            }
            self.ws();
        }
        Ok(Value::Object(values))
    }
    fn number(&mut self) -> Result<Value, Error> {
        let start = self.pos;
        if self.take(b'-') && self.input.get(self.pos).is_none() {
            return Err(invalid("invalid_number", start, "incomplete number"));
        }
        if self.take(b'0') {
            if self.input.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(invalid("invalid_number", self.pos, "leading zero"));
            }
        } else {
            self.digits(true)?;
        }
        if self.take(b'.') {
            self.digits(true)?;
        }
        if self.take(b'e') || self.take(b'E') {
            if !self.take(b'+') {
                self.take(b'-');
            }
            self.digits(true)?;
        }
        let raw = std::str::from_utf8(&self.input[start..self.pos]).unwrap();
        if let Some(index) = raw.find(['e', 'E']) {
            let exponent = raw[index + 1..].parse::<i32>().map_err(|_| {
                unsupported(
                    "unsupported_number",
                    start,
                    "exponent is outside profile range",
                )
            })?;
            if !(-308..=308).contains(&exponent) {
                return Err(unsupported(
                    "unsupported_number",
                    start,
                    "exponent magnitude exceeds profile bound",
                ));
            }
        }
        let normalized = normalize_number(raw, start)?;
        Ok(Value::Number(normalized))
    }
    fn digits(&mut self, required: bool) -> Result<(), Error> {
        let start = self.pos;
        while self.input.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if required && start == self.pos {
            Err(invalid("invalid_number", self.pos, "expected digit"))
        } else {
            Ok(())
        }
    }
    fn take(&mut self, b: u8) -> bool {
        if self.input.get(self.pos) == Some(&b) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}
fn normalize_number(raw: &str, offset: usize) -> Result<String, Error> {
    let negative = raw.starts_with('-');
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let exponent_index = unsigned.find(['e', 'E']);
    let (mantissa, exponent) = match exponent_index {
        Some(index) => {
            let parsed = unsigned[index + 1..].parse::<i32>().map_err(|_| {
                unsupported(
                    "unsupported_number",
                    offset,
                    "exponent is outside profile range",
                )
            })?;
            (&unsigned[..index], parsed)
        }
        None => (unsigned, 0),
    };
    if !(-308..=308).contains(&exponent) {
        return Err(unsupported(
            "unsupported_number",
            offset,
            "exponent magnitude exceeds profile bound",
        ));
    }

    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{integer}{fraction}");
    let digit_bytes = digits.as_bytes();
    let first_nonzero = digit_bytes
        .iter()
        .position(|digit| *digit != b'0')
        .unwrap_or(digit_bytes.len());
    if first_nonzero == digit_bytes.len() {
        return Ok("0".into());
    }
    let after_last_nonzero = digit_bytes
        .iter()
        .rposition(|digit| *digit != b'0')
        .expect("a nonzero digit was found")
        + 1;
    let significant = &digits[first_nonzero..after_last_nonzero];
    let point = integer.len() as i128 + exponent as i128 - first_nonzero as i128;

    let mut normalized = if point <= 0 {
        let leading_fractional_zeroes = usize::try_from(-point)
            .expect("negative decimal position is bounded by input length and exponent limit");
        format!("0.{}{}", "0".repeat(leading_fractional_zeroes), significant)
    } else if point >= significant.len() as i128 {
        let trailing_integer_zeroes = usize::try_from(point - significant.len() as i128)
            .expect("positive decimal position is bounded by input length and exponent limit");
        format!("{}{}", significant, "0".repeat(trailing_integer_zeroes))
    } else {
        let split = usize::try_from(point).expect("positive decimal position fits in usize");
        format!("{}.{}", &significant[..split], &significant[split..])
    };
    if negative {
        normalized.insert(0, '-');
    }
    Ok(normalized)
}
fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => out.extend_from_slice(n.as_bytes()),
        Value::String(s) => encode_string(s, out),
        Value::Array(xs) => {
            out.push(b'[');
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode(x, out);
            }
            out.push(b']');
        }
        Value::Object(xs) => {
            out.push(b'{');
            for (i, (k, x)) in xs.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                encode_string(k, out);
                out.push(b':');
                encode(x, out);
            }
            out.push(b'}');
        }
    }
}
fn encode_string(value: &str, out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    for character in value.chars() {
        match character {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\u{08}' => out.extend_from_slice(b"\\b"),
            '\t' => out.extend_from_slice(b"\\t"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\u{0c}' => out.extend_from_slice(b"\\f"),
            '\r' => out.extend_from_slice(b"\\r"),
            control if control <= '\u{1f}' => {
                let byte = control as u8;
                out.extend_from_slice(b"\\u00");
                out.push(HEX[usize::from(byte >> 4)]);
                out.push(HEX[usize::from(byte & 0x0f)]);
            }
            other => {
                let mut encoded = [0; 4];
                out.extend_from_slice(other.encode_utf8(&mut encoded).as_bytes());
            }
        }
    }
    out.push(b'"');
}
fn invalid(kind: &'static str, offset: usize, message: impl Into<String>) -> Error {
    Error::Invalid(Diagnostic {
        kind,
        offset,
        message: message.into(),
    })
}
fn limit(kind: &'static str, offset: usize, message: impl Into<String>) -> Error {
    Error::Limit(Diagnostic {
        kind,
        offset,
        message: message.into(),
    })
}
fn unsupported(kind: &'static str, offset: usize, message: impl Into<String>) -> Error {
    Error::Unsupported(Diagnostic {
        kind,
        offset,
        message: message.into(),
    })
}
