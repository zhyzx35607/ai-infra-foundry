use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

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
        while self
            .input
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        self.ws();
        if depth > self.limits.max_depth {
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
        let n: serde_json::Number = serde_json::from_str(raw)
            .map_err(|_| invalid("invalid_number", start, "number is outside supported range"))?;
        let normalized = normalize_number(&n, start)?;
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
fn normalize_number(n: &serde_json::Number, offset: usize) -> Result<String, Error> {
    let s = n.to_string();
    if !s.contains(['e', 'E']) {
        let negative = s.starts_with('-');
        let unsigned = s.trim_start_matches('-');
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let mut digits = format!("{whole}{fraction}");
        let mut scale = fraction.len();
        while scale > 0 && digits.ends_with('0') {
            digits.pop();
            scale -= 1;
        }
        while digits.starts_with('0') && digits.len() > 1 {
            digits.remove(0);
        }
        if digits.is_empty() {
            digits.push('0');
        }
        let mut out = if scale == 0 {
            digits
        } else if digits.len() <= scale {
            format!("0.{}{}", "0".repeat(scale - digits.len()), digits)
        } else {
            format!(
                "{}.{}",
                &digits[..digits.len() - scale],
                &digits[digits.len() - scale..]
            )
        };
        if negative && out != "0" {
            out.insert(0, '-');
        }
        return Ok(out);
    }
    if let Some(i) = s.find(['e', 'E']) {
        let mant = &s[..i];
        let exp: i32 = s[i + 1..]
            .parse()
            .map_err(|_| invalid("invalid_number", offset, "exponent out of range"))?;
        if !(-308..=308).contains(&exp) {
            return Err(unsupported(
                "unsupported_number",
                offset,
                "exponent magnitude exceeds profile bound",
            ));
        }
        let neg = mant.starts_with('-');
        let m = mant.trim_start_matches('-');
        let point = m.find('.').unwrap_or(m.len()) as i32;
        let digits: String = m.chars().filter(|c| *c != '.').collect();
        let target = point + exp;
        let mut out = if target <= 0 {
            format!("0.{}{}", "0".repeat((-target) as usize), digits)
        } else if target as usize >= digits.len() {
            format!("{}{}", digits, "0".repeat(target as usize - digits.len()))
        } else {
            format!(
                "{}.{}",
                &digits[..target as usize],
                &digits[target as usize..]
            )
        };
        if out.contains('.') {
            while out.ends_with('0') {
                out.pop();
            }
            if out.ends_with('.') {
                out.pop();
            }
        }
        while out.starts_with('0') && out.len() > 1 && out.as_bytes()[1] != b'.' {
            out.remove(0);
        }
        if out.starts_with('.') {
            out.insert(0, '0');
        }
        if out.is_empty() {
            out.push('0');
        }
        if neg && out != "0" {
            out.insert(0, '-');
        }
        Ok(out)
    } else if s == "-0" {
        Ok("0".into())
    } else {
        Ok(s)
    }
}
fn encode(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Number(n) => out.extend_from_slice(n.as_bytes()),
        Value::String(s) => out.extend_from_slice(serde_json::to_string(s).unwrap().as_bytes()),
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
                encode(&Value::String(k.clone()), out);
                out.push(b':');
                encode(x, out);
            }
            out.push(b'}');
        }
    }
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
