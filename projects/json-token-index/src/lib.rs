use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_tokens: usize,
    pub max_depth: usize,
    pub max_string_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_tokens: 4_000_000,
            max_depth: 256,
            max_string_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Object,
    Array,
    String,
    Number,
    Boolean,
    Null,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub start: usize,
    pub end: usize,
    pub depth: usize,
    pub parent: Option<usize>,
    /// Exclusive token index after this token and all its descendants.
    pub subtree_end: usize,
    /// For an object member's value, the index of its string key token.
    pub key_token: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathSegment {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    InputLimit,
    TokenLimit,
    DepthLimit,
    StringLimit,
    UnexpectedByte,
    UnexpectedEnd,
    InvalidUtf8,
    InvalidEscape,
    InvalidUnicode,
    InvalidNumber,
    TrailingData,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub kind: ErrorKind,
    pub offset: usize,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.kind, self.offset)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::InputLimit => "input byte limit exceeded",
            Self::TokenLimit => "token limit exceeded",
            Self::DepthLimit => "nesting depth limit exceeded",
            Self::StringLimit => "string length limit exceeded",
            Self::UnexpectedByte => "unexpected byte",
            Self::UnexpectedEnd => "truncated JSON input",
            Self::InvalidUtf8 => "invalid UTF-8",
            Self::InvalidEscape => "invalid string escape",
            Self::InvalidUnicode => "invalid Unicode escape or surrogate pair",
            Self::InvalidNumber => "invalid number",
            Self::TrailingData => "trailing data after JSON value",
        };
        f.write_str(label)
    }
}

impl std::error::Error for ParseError {}

#[derive(Clone, Debug)]
pub struct TokenIndex {
    tokens: Vec<Token>,
}

impl TokenIndex {
    pub fn parse(source: &[u8], limits: Limits) -> Result<Self, ParseError> {
        if source.len() > limits.max_input_bytes {
            return Err(ParseError {
                kind: ErrorKind::InputLimit,
                offset: limits.max_input_bytes,
            });
        }
        Parser::new(source, limits).parse()
    }

    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }
    /// Bytes allocated for token storage, including unused vector capacity.
    pub fn retained_metadata_bytes(&self) -> usize {
        self.tokens.capacity() * std::mem::size_of::<Token>()
    }

    /// Resolve object keys and array indices. Duplicate object keys resolve to the first member.
    pub fn lookup(&self, source: &[u8], path: &[PathSegment]) -> Option<&Token> {
        self.tokens.first()?;
        let mut current_index = 0usize;
        for segment in path {
            let parent = &self.tokens[current_index];
            match (parent.kind, segment) {
                (TokenKind::Object, PathSegment::Key(wanted)) => {
                    let mut found = None;
                    let mut i = current_index + 1;
                    while i < parent.subtree_end {
                        let token = &self.tokens[i];
                        if token.parent == Some(current_index) && token.key_token.is_some() {
                            let key_idx = token.key_token?;
                            if decode_string(source, &self.tokens[key_idx]).ok()?.as_str() == wanted
                            {
                                found = Some(i);
                                break;
                            }
                        }
                        i = match (
                            token.parent == Some(current_index),
                            token.kind,
                            token.key_token,
                        ) {
                            (true, TokenKind::String, None) => i + 1,
                            (true, _, _) => token.subtree_end,
                            _ => i + 1,
                        };
                    }
                    current_index = found?;
                }
                (TokenKind::Array, PathSegment::Index(wanted)) => {
                    let mut ordinal = 0usize;
                    let mut found = None;
                    let mut i = current_index + 1;
                    while i < parent.subtree_end {
                        let token = &self.tokens[i];
                        if token.parent == Some(current_index) {
                            if ordinal == *wanted {
                                found = Some(i);
                                break;
                            }
                            ordinal += 1;
                            i = token.subtree_end;
                        } else {
                            i += 1;
                        }
                    }
                    current_index = found?;
                }
                _ => return None,
            }
        }
        Some(&self.tokens[current_index])
    }
}

/// Incremental input adapter. Chunks may split UTF-8 scalars, escapes, or delimiters;
/// parsing and token allocation occur on `finish`, while accumulated bytes obey the cap.
pub struct JsonIndexer {
    bytes: Vec<u8>,
    limits: Limits,
}

impl JsonIndexer {
    pub fn new(limits: Limits) -> Self {
        Self {
            bytes: Vec::new(),
            limits,
        }
    }
    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), ParseError> {
        let remaining = self.limits.max_input_bytes.saturating_sub(self.bytes.len());
        if chunk.len() > remaining {
            return Err(ParseError {
                kind: ErrorKind::InputLimit,
                offset: self.limits.max_input_bytes,
            });
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }
    pub fn finish(self) -> Result<TokenIndex, ParseError> {
        TokenIndex::parse(&self.bytes, self.limits)
    }
}

#[derive(Clone, Copy)]
enum FrameState {
    ObjectKeyOrEnd,
    ObjectKey,
    ObjectColon,
    ObjectValue,
    ObjectCommaOrEnd,
    ArrayValueOrEnd,
    ArrayValue,
    ArrayCommaOrEnd,
}
struct Frame {
    token: usize,
    state: FrameState,
    pending_key: Option<usize>,
}

struct Parser<'a> {
    source: &'a [u8],
    limits: Limits,
    pos: usize,
    tokens: Vec<Token>,
    frames: Vec<Frame>,
}

impl<'a> Parser<'a> {
    fn new(source: &'a [u8], limits: Limits) -> Self {
        Self {
            source,
            limits,
            pos: 0,
            tokens: Vec::new(),
            frames: Vec::new(),
        }
    }

    fn parse(mut self) -> Result<TokenIndex, ParseError> {
        self.ws();
        if self.pos == self.source.len() {
            return Err(self.err(ErrorKind::UnexpectedEnd, self.pos));
        }
        self.value(None, None, 0)?;
        loop {
            self.ws();
            let Some(frame) = self.frames.last() else {
                break;
            };
            let top = frame.token;
            let state = frame.state;
            match state {
                FrameState::ObjectKeyOrEnd | FrameState::ObjectKey => match self.peek() {
                    Some(b'}') if matches!(state, FrameState::ObjectKeyOrEnd) => {
                        self.pos += 1;
                        self.close(top);
                    }
                    Some(b'"') => {
                        let key = self.string_token(Some(top), self.tokens[top].depth + 1)?;
                        let frame = self.frames.last_mut().expect("frame exists");
                        frame.pending_key = Some(key);
                        frame.state = FrameState::ObjectColon;
                    }
                    Some(_) => return Err(self.err(ErrorKind::UnexpectedByte, self.pos)),
                    None => return Err(self.err(ErrorKind::UnexpectedEnd, self.pos)),
                },
                FrameState::ObjectColon => {
                    if self.peek() != Some(b':') {
                        return Err(self.err(
                            if self.peek().is_none() {
                                ErrorKind::UnexpectedEnd
                            } else {
                                ErrorKind::UnexpectedByte
                            },
                            self.pos,
                        ));
                    }
                    self.pos += 1;
                    self.frames.last_mut().expect("frame exists").state = FrameState::ObjectValue;
                }
                FrameState::ObjectValue | FrameState::ArrayValueOrEnd | FrameState::ArrayValue => {
                    if matches!(state, FrameState::ArrayValueOrEnd) && self.peek() == Some(b']') {
                        self.pos += 1;
                        self.close(top);
                        continue;
                    }
                    let (parent, key, depth) = if matches!(state, FrameState::ObjectValue) {
                        let key = self.frames.last().and_then(|f| f.pending_key);
                        (Some(top), key, self.tokens[top].depth + 1)
                    } else {
                        (Some(top), None, self.tokens[top].depth + 1)
                    };
                    self.frames.last_mut().expect("frame exists").state =
                        if matches!(state, FrameState::ObjectValue) {
                            FrameState::ObjectCommaOrEnd
                        } else {
                            FrameState::ArrayCommaOrEnd
                        };
                    self.value(parent, key, depth)?;
                }
                FrameState::ObjectCommaOrEnd | FrameState::ArrayCommaOrEnd => match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                        self.frames.last_mut().expect("frame exists").state =
                            if matches!(state, FrameState::ObjectCommaOrEnd) {
                                FrameState::ObjectKey
                            } else {
                                FrameState::ArrayValue
                            };
                        self.ws();
                        if self.peek() == Some(b'}') || self.peek() == Some(b']') {
                            return Err(self.err(ErrorKind::UnexpectedByte, self.pos));
                        }
                    }
                    Some(b'}') if matches!(state, FrameState::ObjectCommaOrEnd) => {
                        self.pos += 1;
                        self.close(top);
                    }
                    Some(b']') if matches!(state, FrameState::ArrayCommaOrEnd) => {
                        self.pos += 1;
                        self.close(top);
                    }
                    Some(_) => return Err(self.err(ErrorKind::UnexpectedByte, self.pos)),
                    None => return Err(self.err(ErrorKind::UnexpectedEnd, self.pos)),
                },
            }
        }
        self.ws();
        if self.pos != self.source.len() {
            return Err(self.err(ErrorKind::TrailingData, self.pos));
        }
        Ok(TokenIndex {
            tokens: self.tokens,
        })
    }

    fn value(
        &mut self,
        parent: Option<usize>,
        key_token: Option<usize>,
        depth: usize,
    ) -> Result<usize, ParseError> {
        self.ws();
        let start = self.pos;
        let Some(byte) = self.peek() else {
            return Err(self.err(ErrorKind::UnexpectedEnd, self.pos));
        };
        if matches!(byte, b'{' | b'[') && depth > self.limits.max_depth {
            return Err(self.err(ErrorKind::DepthLimit, start));
        }
        match byte {
            b'{' | b'[' => {
                let kind = if byte == b'{' {
                    TokenKind::Object
                } else {
                    TokenKind::Array
                };
                let idx = self.push(
                    Token {
                        kind,
                        start,
                        end: start + 1,
                        depth,
                        parent,
                        subtree_end: 0,
                        key_token,
                    },
                    start,
                )?;
                self.pos += 1;
                self.frames.push(Frame {
                    token: idx,
                    state: if byte == b'{' {
                        FrameState::ObjectKeyOrEnd
                    } else {
                        FrameState::ArrayValueOrEnd
                    },
                    pending_key: None,
                });
                Ok(idx)
            }
            b'"' => {
                let idx = self.string_token(parent, depth)?;
                if let Some(k) = key_token {
                    self.tokens[idx].key_token = Some(k);
                }
                Ok(idx)
            }
            b't' => self.literal(b"true", TokenKind::Boolean, parent, key_token, depth),
            b'f' => self.literal(b"false", TokenKind::Boolean, parent, key_token, depth),
            b'n' => self.literal(b"null", TokenKind::Null, parent, key_token, depth),
            b'-' | b'0'..=b'9' => self.number(parent, key_token, depth),
            _ => Err(self.err(ErrorKind::UnexpectedByte, self.pos)),
        }
    }

    fn string_token(&mut self, parent: Option<usize>, depth: usize) -> Result<usize, ParseError> {
        let start = self.pos;
        self.pos += 1;
        let mut decoded_bytes = 0usize;
        loop {
            let Some(byte) = self.peek() else {
                return Err(self.err(ErrorKind::UnexpectedEnd, self.pos));
            };
            match byte {
                b'"' => {
                    self.pos += 1;
                    break;
                }
                0x00..=0x1f => return Err(self.err(ErrorKind::UnexpectedByte, self.pos)),
                b'\\' => {
                    let slash = self.pos;
                    self.pos += 1;
                    let Some(esc) = self.peek() else {
                        return Err(self.err(ErrorKind::UnexpectedEnd, self.pos));
                    };
                    self.pos += 1;
                    match esc {
                        b'"' | b'\\' | b'/' => decoded_bytes += 1,
                        b'b' | b'f' | b'n' | b'r' | b't' => decoded_bytes += 1,
                        b'u' => {
                            let first = self.hex4(slash)?;
                            let scalar = if (0xd800..=0xdbff).contains(&first) {
                                if self.source.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err(self.err(ErrorKind::InvalidUnicode, slash));
                                }
                                self.pos += 2;
                                let second = self.hex4(slash)?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err(self.err(ErrorKind::InvalidUnicode, slash));
                                }
                                0x10000
                                    + (((first - 0xd800) as u32) << 10)
                                    + (second - 0xdc00) as u32
                            } else if (0xdc00..=0xdfff).contains(&first) {
                                return Err(self.err(ErrorKind::InvalidUnicode, slash));
                            } else {
                                first as u32
                            };
                            decoded_bytes +=
                                char::from_u32(scalar).expect("valid scalar").len_utf8();
                        }
                        _ => return Err(self.err(ErrorKind::InvalidEscape, slash)),
                    }
                }
                _ => {
                    if byte.is_ascii() {
                        decoded_bytes += 1;
                        self.pos += 1;
                    } else {
                        let width = match byte {
                            0xc2..=0xdf => 2,
                            0xe0..=0xef => 3,
                            0xf0..=0xf4 => 4,
                            _ => return Err(self.err(ErrorKind::InvalidUtf8, self.pos)),
                        };
                        let end = self.pos + width;
                        let scalar = if end > self.source.len() {
                            let remaining = &self.source[self.pos..];
                            let error = std::str::from_utf8(remaining).unwrap_err();
                            return Err(
                                self.err(ErrorKind::InvalidUtf8, self.pos + error.valid_up_to())
                            );
                        } else {
                            &self.source[self.pos..end]
                        };
                        let text = std::str::from_utf8(scalar).map_err(|e| {
                            self.err(ErrorKind::InvalidUtf8, self.pos + e.valid_up_to())
                        })?;
                        let ch = text.chars().next().expect("complete scalar");
                        decoded_bytes += ch.len_utf8();
                        self.pos = end;
                    }
                }
            }
            if decoded_bytes > self.limits.max_string_bytes {
                return Err(self.err(ErrorKind::StringLimit, self.pos));
            }
        }
        if decoded_bytes > self.limits.max_string_bytes {
            return Err(self.err(ErrorKind::StringLimit, self.pos));
        }
        self.push(
            Token {
                kind: TokenKind::String,
                start,
                end: self.pos,
                depth,
                parent,
                subtree_end: 0,
                key_token: None,
            },
            start,
        )
    }

    fn hex4(&mut self, slash: usize) -> Result<u16, ParseError> {
        let mut value = 0u16;
        for _ in 0..4 {
            let Some(b) = self.peek() else {
                return Err(self.err(ErrorKind::UnexpectedEnd, self.pos));
            };
            self.pos += 1;
            let digit = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return Err(self.err(ErrorKind::InvalidUnicode, slash)),
            };
            value = (value << 4) | digit as u16;
        }
        Ok(value)
    }

    fn number(
        &mut self,
        parent: Option<usize>,
        key_token: Option<usize>,
        depth: usize,
    ) -> Result<usize, ParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.err(ErrorKind::InvalidNumber, self.pos));
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => {
                return Err(self.err(
                    if self.peek().is_none() {
                        ErrorKind::UnexpectedEnd
                    } else {
                        ErrorKind::InvalidNumber
                    },
                    self.pos,
                ))
            }
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err(
                    if self.peek().is_none() {
                        ErrorKind::UnexpectedEnd
                    } else {
                        ErrorKind::InvalidNumber
                    },
                    self.pos,
                ));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err(
                    if self.peek().is_none() {
                        ErrorKind::UnexpectedEnd
                    } else {
                        ErrorKind::InvalidNumber
                    },
                    self.pos,
                ));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        self.push(
            Token {
                kind: TokenKind::Number,
                start,
                end: self.pos,
                depth,
                parent,
                subtree_end: 0,
                key_token,
            },
            start,
        )
    }

    fn literal(
        &mut self,
        literal: &[u8],
        kind: TokenKind,
        parent: Option<usize>,
        key_token: Option<usize>,
        depth: usize,
    ) -> Result<usize, ParseError> {
        let start = self.pos;
        for expected in literal {
            if self.peek() != Some(*expected) {
                return Err(self.err(
                    if self.peek().is_none() {
                        ErrorKind::UnexpectedEnd
                    } else {
                        ErrorKind::UnexpectedByte
                    },
                    self.pos,
                ));
            }
            self.pos += 1;
        }
        self.push(
            Token {
                kind,
                start,
                end: self.pos,
                depth,
                parent,
                subtree_end: 0,
                key_token,
            },
            start,
        )
    }

    fn push(&mut self, mut token: Token, offset: usize) -> Result<usize, ParseError> {
        if self.tokens.len() >= self.limits.max_tokens {
            return Err(self.err(ErrorKind::TokenLimit, offset));
        }
        let idx = self.tokens.len();
        token.subtree_end = idx + 1;
        self.tokens.push(token);
        Ok(idx)
    }
    fn close(&mut self, idx: usize) {
        self.tokens[idx].end = self.pos;
        self.tokens[idx].subtree_end = self.tokens.len();
        self.frames.pop();
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.source.get(self.pos).copied()
    }
    fn err(&self, kind: ErrorKind, offset: usize) -> ParseError {
        ParseError { kind, offset }
    }
}

fn decode_string(source: &[u8], token: &Token) -> Result<String, ParseError> {
    let slice = source.get(token.start..token.end).ok_or(ParseError {
        kind: ErrorKind::UnexpectedEnd,
        offset: token.start,
    })?;
    serde_json::from_slice::<String>(slice).map_err(|e| ParseError {
        kind: ErrorKind::InvalidEscape,
        offset: token.start + e.column().saturating_sub(1),
    })
}
