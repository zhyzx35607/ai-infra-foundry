pub mod path;

pub use path::{PathError, Projection};
use std::error::Error;
use std::fmt;

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_nesting_depth: usize,
    pub max_buffered_input_bytes: usize,
    pub max_output_bytes: usize,
    pub max_buffered_capture_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_nesting_depth: 256,
            max_buffered_input_bytes: 1024 * 1024,
            max_output_bytes: 16 * 1024 * 1024,
            max_buffered_capture_bytes: 32 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub path: String,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub bytes_consumed: u64,
    pub peak_buffered_input: usize,
    pub peak_buffered_capture_bytes: usize,
    pub emitted_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError(String);

impl fmt::Display for StreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for StreamError {}

impl From<String> for StreamError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

pub struct StreamExtractor {
    projection: Projection,
    limits: Limits,
    lexer: Lexer,
    stack: Vec<Frame>,
    root_complete: bool,
    captures: Vec<Capture>,
    capture_bytes: usize,
    stats: Stats,
    failed: bool,
}

impl StreamExtractor {
    pub fn new(projection: Projection, limits: Limits) -> Self {
        Self {
            projection,
            lexer: Lexer::default(),
            limits,
            stack: Vec::new(),
            root_complete: false,
            captures: Vec::new(),
            capture_bytes: 0,
            stats: Stats::default(),
            failed: false,
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Match>, StreamError> {
        if self.failed {
            return Err(StreamError::from(
                "stream extractor cannot continue after an earlier error".to_owned(),
            ));
        }
        let result = self.feed_inner(input);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn feed_inner(&mut self, input: &[u8]) -> Result<Vec<Match>, StreamError> {
        let mut output = Vec::new();
        for byte in input {
            let offset = self.stats.bytes_consumed;
            self.stats.bytes_consumed += 1;
            self.append_capture_byte(*byte)?;
            let tokens = self
                .lexer
                .push(*byte, offset, self.limits.max_buffered_input_bytes)?;
            self.stats.peak_buffered_input = self
                .stats
                .peak_buffered_input
                .max(self.lexer.pending_bytes())
                .max(
                    tokens
                        .iter()
                        .map(|token| token.raw.len())
                        .max()
                        .unwrap_or(0),
                );
            for token in tokens {
                self.consume(token, &mut output)?;
            }
        }
        Ok(output)
    }

    pub fn finish(&mut self) -> Result<Vec<Match>, StreamError> {
        if self.failed {
            return Err(StreamError::from(
                "stream extractor cannot continue after an earlier error".to_owned(),
            ));
        }
        let result = self.finish_inner();
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn finish_inner(&mut self) -> Result<Vec<Match>, StreamError> {
        let mut output = Vec::new();
        for token in self.lexer.finish()? {
            self.consume(token, &mut output)?;
        }
        if !self.root_complete || !self.stack.is_empty() {
            return Err(StreamError::from("incomplete JSON document".to_owned()));
        }
        Ok(output)
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    fn append_capture_byte(&mut self, byte: u8) -> Result<(), StreamError> {
        for capture in &mut self.captures {
            capture.bytes.push(byte);
            if capture.bytes.len() > self.limits.max_output_bytes {
                return Err(StreamError::from(format!(
                    "selected value exceeds output limit of {} bytes",
                    self.limits.max_output_bytes
                )));
            }
        }
        self.capture_bytes += self.captures.len();
        if self.capture_bytes > self.limits.max_buffered_capture_bytes {
            return Err(StreamError::from(format!(
                "selected values exceed capture buffer limit of {} bytes",
                self.limits.max_buffered_capture_bytes
            )));
        }
        self.stats.peak_buffered_capture_bytes = self
            .stats
            .peak_buffered_capture_bytes
            .max(self.capture_bytes);
        Ok(())
    }

    fn consume(&mut self, token: Token, output: &mut Vec<Match>) -> Result<(), StreamError> {
        if self.stack.is_empty() {
            if self.root_complete {
                return Err(StreamError::from(
                    "unexpected data after the JSON value".to_owned(),
                ));
            }
            let states = self.projection.root_states();
            self.consume_value(token, states, output)?;
            if self.stack.is_empty() {
                self.root_complete = true;
            }
            return Ok(());
        }

        let stack_depth = self.stack.len();
        let token_kind = token.kind.clone();
        let transition = match self.stack.last_mut().expect("stack is nonempty") {
            Frame::Object { states, phase, key } => match *phase {
                ObjectPhase::KeyOrEnd | ObjectPhase::Key => match token_kind {
                    TokenKind::String(value) => {
                        *key = Some(value);
                        *phase = ObjectPhase::Colon;
                        Transition::Consumed
                    }
                    TokenKind::ObjectEnd if *phase == ObjectPhase::KeyOrEnd => {
                        Transition::CloseObject
                    }
                    _ => return Err(unexpected_token("object key or '}'", &token.kind)),
                },
                ObjectPhase::Colon => {
                    if token.kind == TokenKind::Colon {
                        *phase = ObjectPhase::Value;
                        Transition::Consumed
                    } else {
                        return Err(unexpected_token("':'", &token.kind));
                    }
                }
                ObjectPhase::Value => {
                    let key = key
                        .take()
                        .ok_or_else(|| StreamError::from("object value has no key".to_owned()))?;
                    let child_states = self.projection.object_children(states, &key);
                    *phase = ObjectPhase::CommaOrEnd;
                    Transition::Value(child_states)
                }
                ObjectPhase::CommaOrEnd => {
                    if token.kind == TokenKind::Comma {
                        *phase = ObjectPhase::Key;
                        Transition::Consumed
                    } else if token.kind == TokenKind::ObjectEnd {
                        Transition::CloseObject
                    } else {
                        return Err(unexpected_token("',' or '}'", &token.kind));
                    }
                }
            },
            Frame::Array {
                states,
                phase,
                next_index,
            } => match *phase {
                ArrayPhase::ValueOrEnd | ArrayPhase::Value => {
                    if token.kind == TokenKind::ArrayEnd && *phase == ArrayPhase::ValueOrEnd {
                        Transition::CloseArray
                    } else {
                        let child_states = self.projection.array_children(states, *next_index);
                        *next_index += 1;
                        *phase = ArrayPhase::CommaOrEnd;
                        Transition::Value(child_states)
                    }
                }
                ArrayPhase::CommaOrEnd => {
                    if token.kind == TokenKind::Comma {
                        *phase = ArrayPhase::Value;
                        Transition::Consumed
                    } else if token.kind == TokenKind::ArrayEnd {
                        Transition::CloseArray
                    } else {
                        return Err(unexpected_token("',' or ']'", &token.kind));
                    }
                }
            },
        };

        match transition {
            Transition::Consumed => Ok(()),
            Transition::Value(states) => self.consume_value(token, states, output),
            Transition::CloseObject if matches!(token.kind, TokenKind::ObjectEnd) => {
                self.finish_container(stack_depth, output);
                self.stack.pop();
                if self.stack.is_empty() {
                    self.root_complete = true;
                }
                Ok(())
            }
            Transition::CloseArray if matches!(token.kind, TokenKind::ArrayEnd) => {
                self.finish_container(stack_depth, output);
                self.stack.pop();
                if self.stack.is_empty() {
                    self.root_complete = true;
                }
                Ok(())
            }
            Transition::CloseObject | Transition::CloseArray => {
                Err(unexpected_token("matching closing delimiter", &token.kind))
            }
        }
    }

    fn consume_value(
        &mut self,
        token: Token,
        states: Vec<usize>,
        output: &mut Vec<Match>,
    ) -> Result<(), StreamError> {
        match token.kind {
            TokenKind::ObjectStart => {
                self.start_capture(&states, token.raw)?;
                let next_depth = self.stack.len() + 1;
                if next_depth > self.limits.max_nesting_depth {
                    return Err(StreamError::from(format!(
                        "JSON nesting depth exceeds limit of {}",
                        self.limits.max_nesting_depth
                    )));
                }
                self.stack.push(Frame::Object {
                    states,
                    phase: ObjectPhase::KeyOrEnd,
                    key: None,
                });
                Ok(())
            }
            TokenKind::ArrayStart => {
                self.start_capture(&states, token.raw)?;
                let next_depth = self.stack.len() + 1;
                if next_depth > self.limits.max_nesting_depth {
                    return Err(StreamError::from(format!(
                        "JSON nesting depth exceeds limit of {}",
                        self.limits.max_nesting_depth
                    )));
                }
                self.stack.push(Frame::Array {
                    states,
                    phase: ArrayPhase::ValueOrEnd,
                    next_index: 0,
                });
                Ok(())
            }
            TokenKind::String(_) | TokenKind::Primitive => {
                let labels = self.projection.terminals(&states);
                if !labels.is_empty() {
                    self.ensure_output_size(token.raw.len())?;
                    self.emit(labels, token.raw, output);
                }
                Ok(())
            }
            _ => Err(unexpected_token("JSON value", &token.kind)),
        }
    }

    fn start_capture(&mut self, states: &[usize], first_bytes: Vec<u8>) -> Result<(), StreamError> {
        let labels = self.projection.terminals(states);
        if labels.is_empty() {
            return Ok(());
        }
        self.ensure_output_size(first_bytes.len())?;
        self.capture_bytes += first_bytes.len();
        if self.capture_bytes > self.limits.max_buffered_capture_bytes {
            return Err(StreamError::from(format!(
                "selected values exceed capture buffer limit of {} bytes",
                self.limits.max_buffered_capture_bytes
            )));
        }
        self.stats.peak_buffered_capture_bytes = self
            .stats
            .peak_buffered_capture_bytes
            .max(self.capture_bytes);
        self.captures.push(Capture {
            depth: self.stack.len() + 1,
            labels,
            bytes: first_bytes,
        });
        Ok(())
    }

    fn finish_container(&mut self, depth: usize, output: &mut Vec<Match>) {
        let captures = std::mem::take(&mut self.captures);
        for capture in captures {
            if capture.depth == depth {
                self.capture_bytes -= capture.bytes.len();
                self.emit(capture.labels, capture.bytes, output);
            } else {
                self.captures.push(capture);
            }
        }
    }

    fn ensure_output_size(&self, size: usize) -> Result<(), StreamError> {
        if size > self.limits.max_output_bytes {
            return Err(StreamError::from(format!(
                "selected value exceeds output limit of {} bytes",
                self.limits.max_output_bytes
            )));
        }
        Ok(())
    }

    fn emit(&mut self, labels: Vec<String>, value: Vec<u8>, output: &mut Vec<Match>) {
        for path in labels {
            self.stats.emitted_bytes += value.len() as u64;
            output.push(Match {
                path,
                value: value.clone(),
            });
        }
    }
}

#[derive(Debug)]
struct Capture {
    depth: usize,
    labels: Vec<String>,
    bytes: Vec<u8>,
}

#[derive(Debug)]
enum Frame {
    Object {
        states: Vec<usize>,
        phase: ObjectPhase,
        key: Option<String>,
    },
    Array {
        states: Vec<usize>,
        phase: ArrayPhase,
        next_index: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectPhase {
    KeyOrEnd,
    Key,
    Colon,
    Value,
    CommaOrEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrayPhase {
    ValueOrEnd,
    Value,
    CommaOrEnd,
}

#[derive(Debug)]
enum Transition {
    Consumed,
    Value(Vec<usize>),
    CloseObject,
    CloseArray,
}

fn unexpected_token(expected: &str, actual: &TokenKind) -> StreamError {
    StreamError::from(format!("expected {}, found {}", expected, actual.name()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TokenKind {
    ObjectStart,
    ObjectEnd,
    ArrayStart,
    ArrayEnd,
    Colon,
    Comma,
    String(String),
    Primitive,
}

impl TokenKind {
    fn name(&self) -> &'static str {
        match self {
            Self::ObjectStart => "'{'",
            Self::ObjectEnd => "'}'",
            Self::ArrayStart => "'['",
            Self::ArrayEnd => "']'",
            Self::Colon => "':'",
            Self::Comma => "','",
            Self::String(_) => "string",
            Self::Primitive => "primitive",
        }
    }
}

#[derive(Debug)]
struct Token {
    kind: TokenKind,
    raw: Vec<u8>,
}

#[derive(Debug, Default)]
struct Lexer {
    mode: LexMode,
}

#[derive(Debug, Default)]
enum LexMode {
    #[default]
    Idle,
    String {
        raw: Vec<u8>,
        escaped: bool,
    },
    Primitive {
        raw: Vec<u8>,
    },
}

impl Lexer {
    fn pending_bytes(&self) -> usize {
        match &self.mode {
            LexMode::Idle => 0,
            LexMode::String { raw, .. } | LexMode::Primitive { raw, .. } => raw.len(),
        }
    }

    fn push(&mut self, byte: u8, offset: u64, max_bytes: usize) -> Result<Vec<Token>, StreamError> {
        let mut tokens = Vec::with_capacity(2);
        let mut reprocess = true;
        while reprocess {
            reprocess = false;
            let mode = std::mem::take(&mut self.mode);
            self.mode = match mode {
                LexMode::Idle => {
                    if is_json_whitespace(byte) {
                        LexMode::Idle
                    } else if let Some(kind) = punctuation(byte) {
                        tokens.push(Token {
                            kind,
                            raw: vec![byte],
                        });
                        LexMode::Idle
                    } else if byte == b'"' {
                        if max_bytes == 0 {
                            return Err(buffer_limit_error(max_bytes));
                        }
                        LexMode::String {
                            raw: vec![byte],
                            escaped: false,
                        }
                    } else if is_primitive_start(byte) {
                        if max_bytes == 0 {
                            return Err(buffer_limit_error(max_bytes));
                        }
                        LexMode::Primitive { raw: vec![byte] }
                    } else {
                        return Err(StreamError::from(format!(
                            "invalid JSON byte 0x{:02x} at offset {}",
                            byte, offset
                        )));
                    }
                }
                LexMode::String {
                    mut raw,
                    mut escaped,
                } => {
                    raw.push(byte);
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        if raw.len() > max_bytes {
                            return Err(buffer_limit_error(max_bytes));
                        }
                        let value: String = serde_json::from_slice(&raw).map_err(|error| {
                            StreamError::from(format!("invalid JSON string: {}", error))
                        })?;
                        tokens.push(Token {
                            kind: TokenKind::String(value),
                            raw,
                        });
                        return self.check_pending(tokens, max_bytes);
                    }
                    if raw.len() > max_bytes {
                        return Err(buffer_limit_error(max_bytes));
                    }
                    LexMode::String { raw, escaped }
                }
                LexMode::Primitive { mut raw } => {
                    if is_primitive_delimiter(byte) {
                        let token = primitive_token(raw)?;
                        tokens.push(token);
                        self.mode = LexMode::Idle;
                        reprocess = true;
                        continue;
                    }
                    raw.push(byte);
                    if raw.len() > max_bytes {
                        return Err(buffer_limit_error(max_bytes));
                    }
                    LexMode::Primitive { raw }
                }
            };
        }
        self.check_pending(tokens, max_bytes)
    }

    fn check_pending(
        &self,
        tokens: Vec<Token>,
        max_bytes: usize,
    ) -> Result<Vec<Token>, StreamError> {
        if self.pending_bytes() > max_bytes {
            return Err(buffer_limit_error(max_bytes));
        }
        Ok(tokens)
    }

    fn finish(&mut self) -> Result<Vec<Token>, StreamError> {
        let mode = std::mem::take(&mut self.mode);
        match mode {
            LexMode::Idle => Ok(Vec::new()),
            LexMode::String { .. } => Err(StreamError::from("unterminated JSON string".to_owned())),
            LexMode::Primitive { raw } => Ok(vec![primitive_token(raw)?]),
        }
    }
}

fn primitive_token(raw: Vec<u8>) -> Result<Token, StreamError> {
    let value: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|error| StreamError::from(format!("invalid JSON primitive: {}", error)))?;
    if value.is_object() || value.is_array() || value.is_string() {
        return Err(StreamError::from("invalid JSON primitive".to_owned()));
    }
    Ok(Token {
        kind: TokenKind::Primitive,
        raw,
    })
}

fn punctuation(byte: u8) -> Option<TokenKind> {
    match byte {
        b'{' => Some(TokenKind::ObjectStart),
        b'}' => Some(TokenKind::ObjectEnd),
        b'[' => Some(TokenKind::ArrayStart),
        b']' => Some(TokenKind::ArrayEnd),
        b':' => Some(TokenKind::Colon),
        b',' => Some(TokenKind::Comma),
        _ => None,
    }
}

fn is_json_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t')
}

fn is_primitive_start(byte: u8) -> bool {
    matches!(byte, b'-' | b'0'..=b'9' | b't' | b'f' | b'n')
}

fn is_primitive_delimiter(byte: u8) -> bool {
    is_json_whitespace(byte) || punctuation(byte).is_some()
}

fn buffer_limit_error(limit: usize) -> StreamError {
    StreamError::from(format!(
        "JSON token exceeds input buffer limit of {} bytes",
        limit
    ))
}

#[cfg(test)]
mod tests {
    use super::{Limits, Match, Projection, StreamExtractor};

    fn projection(paths: &[&str]) -> Projection {
        Projection::compile(
            &paths
                .iter()
                .map(|path| (*path).to_owned())
                .collect::<Vec<_>>(),
        )
        .expect("valid projection")
    }

    fn collect_one_byte_at_a_time(
        input: &[u8],
        projection: Projection,
        limits: Limits,
    ) -> Vec<Match> {
        let mut stream = StreamExtractor::new(projection, limits);
        let mut matches = Vec::new();
        for byte in input {
            matches.extend(
                stream
                    .feed(std::slice::from_ref(byte))
                    .expect("valid chunk"),
            );
        }
        matches.extend(stream.finish().expect("complete JSON"));
        matches
    }

    #[test]
    fn streams_escaped_utf8_values_and_shared_array_branches_across_chunks() {
        let paths = ["$.items[*].id", "$.items[0].text", "$.items[1].text"];
        let input = r#"{"items":[{"id":1,"text":"line\n雪"},{"id":2,"text":{"x":[true,null]}}]}"#
            .as_bytes();
        let found = collect_one_byte_at_a_time(input, projection(&paths), Limits::default());
        let values = found
            .iter()
            .map(|item| {
                (
                    item.path.as_str(),
                    std::str::from_utf8(&item.value).unwrap(),
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            values,
            vec![
                ("$.items[*].id", "1"),
                ("$.items[0].text", r#""line\n雪""#),
                ("$.items[*].id", "2"),
                ("$.items[1].text", r#"{"x":[true,null]}"#),
            ]
        );
    }

    #[test]
    fn emits_each_duplicate_key_occurrence_in_document_order() {
        let found = collect_one_byte_at_a_time(
            br#"{"x":1,"x":{"nested":true}}"#,
            projection(&["$.x"]),
            Limits::default(),
        );
        let values = found
            .iter()
            .map(|item| std::str::from_utf8(&item.value).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(values, vec!["1", r#"{"nested":true}"#]);
    }

    #[test]
    fn enforces_token_nesting_and_selected_output_limits() {
        let mut token_limited = StreamExtractor::new(
            projection(&["$"]),
            Limits {
                max_buffered_input_bytes: 5,
                ..Limits::default()
            },
        );
        assert!(token_limited.feed(br#"{"x":"12345"}"#).is_err());

        let mut depth_limited = StreamExtractor::new(
            projection(&["$"]),
            Limits {
                max_nesting_depth: 1,
                ..Limits::default()
            },
        );
        assert!(depth_limited.feed(br#"{"x":[]}"#).is_err());

        let mut output_limited = StreamExtractor::new(
            projection(&["$.x"]),
            Limits {
                max_output_bytes: 4,
                ..Limits::default()
            },
        );
        assert!(output_limited.feed(br#"{"x":"long"}"#).is_err());
        assert!(output_limited.feed(br#"{"x":1}"#).is_err());

        let mut capture_limited = StreamExtractor::new(
            projection(&["$"]),
            Limits {
                max_buffered_capture_bytes: 3,
                ..Limits::default()
            },
        );
        assert!(capture_limited.feed(br#"{"x":1}"#).is_err());

        let mut zero_buffer = StreamExtractor::new(
            projection(&["$"]),
            Limits {
                max_buffered_input_bytes: 0,
                ..Limits::default()
            },
        );
        assert!(zero_buffer.feed(b"1").is_err());
    }
}
