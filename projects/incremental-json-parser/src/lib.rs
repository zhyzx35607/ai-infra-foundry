//! Bounded incremental JSON value framing.
use serde_json::Value;
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    InputLimit,
    DepthLimit,
    TokenLimit,
    ValueLimit,
    Syntax,
    Truncated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub kind: ErrorKind,
    pub message: String,
}
impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at byte {} ({:?})",
            self.message, self.offset, self.kind
        )
    }
}
impl std::error::Error for ParseError {}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_depth: usize,
    pub max_token_size: usize,
    pub max_input_size: usize,
    pub max_value_size: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 256,
            max_token_size: 16 * 1024 * 1024,
            max_input_size: 1024 * 1024 * 1024,
            max_value_size: 64 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StringMode {
    None,
    Normal,
    Escape,
    Unicode(u8),
}

/// Accepts whitespace-separated JSON values and returns each value as soon as complete.
/// Input bytes retained for the unfinished root are bounded by `max_value_size`.
pub struct Parser {
    limits: Limits,
    offset: usize,
    total: usize,
    value: Vec<u8>,
    depth: usize,
    in_string: bool,
    string_mode: StringMode,
    token_len: usize,
    root_started: bool,
    root_scalar: bool,
    failed: bool,
}
impl Parser {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            offset: 0,
            total: 0,
            value: Vec::new(),
            depth: 0,
            in_string: false,
            string_mode: StringMode::None,
            token_len: 0,
            root_started: false,
            root_scalar: false,
            failed: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Value>, ParseError> {
        if self.failed {
            return Err(self.error(ErrorKind::Syntax, "parser is failed"));
        }
        if bytes.len() > self.limits.max_input_size.saturating_sub(self.total) {
            return self.fail_at(ErrorKind::InputLimit, "input limit exceeded", self.total);
        }
        self.total += bytes.len();
        let mut emitted = Vec::new();
        for &b in bytes {
            if !self.root_started {
                if b.is_ascii_whitespace() {
                    self.offset += 1;
                    continue;
                }
                if !matches!(
                    b,
                    b'[' | b'{' | b'"' | b'-' | b'0'..=b'9' | b't' | b'f' | b'n'
                ) {
                    return self.fail_at(ErrorKind::Syntax, "expected JSON value", self.offset);
                }
                self.root_started = true;
                self.root_scalar = !matches!(b, b'[' | b'{');
            }
            if self.root_scalar
                && !self.in_string
                && (b.is_ascii_whitespace() || matches!(b, b',' | b']' | b'}'))
            {
                let value = match serde_json::from_slice::<Value>(&self.value) {
                    Ok(v) => v,
                    Err(_) => {
                        return self.fail_at(ErrorKind::Syntax, "invalid JSON value", self.offset)
                    }
                };
                emitted.push(value);
                self.value.clear();
                self.root_started = false;
                self.root_scalar = false;
                self.token_len = 0;
                self.offset += 1;
                if b.is_ascii_whitespace() {
                    continue;
                }
                return self.fail_at(
                    ErrorKind::Syntax,
                    "unexpected punctuation after top-level value",
                    self.offset - 1,
                );
            }
            if self.value.len() >= self.limits.max_value_size {
                return self.fail(ErrorKind::ValueLimit, "value size limit exceeded");
            }
            self.value.push(b);
            if self.in_string {
                self.token_len += 1;
                if self.token_len > self.limits.max_token_size {
                    return self.fail(ErrorKind::TokenLimit, "token length limit exceeded");
                }
                match self.string_mode {
                    StringMode::Normal => match b {
                        b'\\' => self.string_mode = StringMode::Escape,
                        b'"' => {
                            self.in_string = false;
                            self.string_mode = StringMode::None;
                            self.token_len = 0;
                        }
                        0..=31 => {
                            return self.fail_at(
                                ErrorKind::Syntax,
                                "unescaped control byte in string",
                                self.offset,
                            )
                        }
                        _ => {}
                    },
                    StringMode::Escape => {
                        if matches!(b, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                            self.string_mode = StringMode::Normal;
                        } else if b == b'u' {
                            self.string_mode = StringMode::Unicode(0);
                        } else {
                            return self.fail_at(
                                ErrorKind::Syntax,
                                "invalid string escape",
                                self.offset,
                            );
                        }
                    }
                    StringMode::Unicode(n) => {
                        self.string_mode = if n == 3 {
                            StringMode::Normal
                        } else {
                            StringMode::Unicode(n + 1)
                        }
                    }
                    StringMode::None => unreachable!(),
                }
            } else {
                match b {
                    b'"' => {
                        self.in_string = true;
                        self.string_mode = StringMode::Normal;
                        self.token_len = 1;
                        if self.token_len > self.limits.max_token_size {
                            return self.fail(ErrorKind::TokenLimit, "token length limit exceeded");
                        }
                    }
                    b'[' | b'{' => {
                        self.depth += 1;
                        if self.depth > self.limits.max_depth {
                            return self
                                .fail(ErrorKind::DepthLimit, "nesting depth limit exceeded");
                        }
                    }
                    b']' | b'}' if self.depth > 0 => {
                        self.depth -= 1;
                    }
                    b']' | b'}' => {
                        return self.fail_at(
                            ErrorKind::Syntax,
                            "unexpected closing delimiter",
                            self.offset,
                        )
                    }
                    _ => {}
                }
            }
            let complete =
                !self.in_string && self.depth == 0 && !self.root_scalar && matches!(b, b']' | b'}');
            if complete {
                let parsed = serde_json::from_slice::<Value>(&self.value)
                    .map_err(|_| self.error(ErrorKind::Syntax, "invalid JSON value"));
                let value = match parsed {
                    Ok(v) => v,
                    Err(e) => {
                        self.failed = true;
                        return Err(e);
                    }
                };
                emitted.push(value);
                self.value.clear();
                self.root_started = false;
                self.root_scalar = false;
                self.token_len = 0;
            }
            self.offset += 1;
        }
        // A delimiter after a scalar was appended before completion; account for bytes offset.
        Ok(emitted)
    }

    pub fn finish(&mut self) -> Result<Vec<Value>, ParseError> {
        if self.failed {
            return Err(self.error(ErrorKind::Syntax, "parser is failed"));
        }
        if !self.root_started {
            return Ok(Vec::new());
        }
        if self.in_string || self.depth != 0 {
            return self.fail(ErrorKind::Truncated, "truncated JSON value");
        }
        match serde_json::from_slice::<Value>(&self.value) {
            Ok(v) => {
                self.value.clear();
                self.root_started = false;
                Ok(vec![v])
            }
            Err(_) => self.fail(ErrorKind::Truncated, "incomplete or invalid JSON value"),
        }
    }
    fn error(&self, kind: ErrorKind, msg: &str) -> ParseError {
        ParseError {
            offset: self.offset,
            kind,
            message: msg.into(),
        }
    }
    fn fail<T>(&mut self, kind: ErrorKind, msg: &str) -> Result<T, ParseError> {
        self.failed = true;
        Err(self.error(kind, msg))
    }
    fn fail_at<T>(&mut self, kind: ErrorKind, msg: &str, offset: usize) -> Result<T, ParseError> {
        self.failed = true;
        Err(ParseError {
            offset,
            kind,
            message: msg.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse_chunks(input: &[u8], split: usize) -> Result<Vec<Value>, ParseError> {
        let mut p = Parser::new(Limits::default());
        let mut out = p.feed(&input[..split])?;
        out.extend(p.feed(&input[split..])?);
        out.extend(p.finish()?);
        Ok(out)
    }
    #[test]
    fn every_boundary_emits_same_values() {
        let input = br#" {"a":[1,true,"x\\n",{"b":null}]} 42 "#;
        let expected = parse_chunks(input, input.len()).unwrap();
        for i in 0..=input.len() {
            assert_eq!(parse_chunks(input, i).unwrap(), expected, "split {i}");
        }
        assert_eq!(expected.len(), 2);
    }
    #[test]
    fn bounded_failures_and_truncation_are_typed() {
        let mut p = Parser::new(Limits {
            max_depth: 1,
            ..Limits::default()
        });
        assert_eq!(p.feed(b"[[").unwrap_err().kind, ErrorKind::DepthLimit);
        let mut p = Parser::new(Limits {
            max_value_size: 2,
            ..Limits::default()
        });
        assert_eq!(p.feed(b"[12").unwrap_err().kind, ErrorKind::ValueLimit);
        let mut p = Parser::new(Limits::default());
        p.feed(b"{\"x\":").unwrap();
        assert_eq!(p.finish().unwrap_err().kind, ErrorKind::Truncated);
    }

    #[test]
    fn scalar_streaming_and_invalid_boundaries() {
        let mut p = Parser::new(Limits::default());
        assert!(p.feed(b"true").unwrap().is_empty());
        assert_eq!(p.feed(b" ").unwrap(), vec![Value::Bool(true)]);
        assert_eq!(p.feed(b"[1]").unwrap(), vec![serde_json::json!([1])]);
        let mut p = Parser::new(Limits::default());
        assert_eq!(p.feed(b"true,").unwrap_err().kind, ErrorKind::Syntax);
        let mut p = Parser::new(Limits::default());
        let e = p.feed(b" \n:").unwrap_err();
        assert_eq!((e.kind, e.offset), (ErrorKind::Syntax, 2));
        let mut p = Parser::new(Limits::default());
        p.feed(b"\"unfinished").unwrap();
        let e = p.finish().unwrap_err();
        assert_eq!(e.kind, ErrorKind::Truncated);
        assert_eq!(e.offset, 11);
    }

    #[test]
    fn rejects_malformed_roots_at_all_splits() {
        for input in [
            b"[1,]".as_slice(),
            b"{\"a\":}",
            b"01",
            b"truex",
            b"\"bad\\x\"",
            b"[1 2]",
        ] {
            for split in 0..=input.len() {
                let mut p = Parser::new(Limits::default());
                let first = p.feed(&input[..split]);
                if first.is_ok() {
                    let second = p.feed(&input[split..]);
                    if second.is_ok() {
                        assert!(p.finish().is_err(), "accepted {:?}", input);
                    }
                }
            }
        }
    }
}
