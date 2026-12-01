use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    StartObject,
    EndObject,
    StartArray,
    EndArray,
    Key(String),
    String(String),
    Number(String),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone)]
pub struct Limits {
    pub max_depth: usize,
    pub max_token_size: usize,
    pub max_input_size: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_depth: 256,
            max_token_size: 16 * 1024 * 1024,
            max_input_size: 1024 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy)]
enum Frame {
    ArrayFirst,
    ArrayValue,
    ArrayComma,
    ObjectFirst,
    ObjectKey,
    ObjectColon,
    ObjectValue,
    ObjectComma,
}

#[derive(Clone, Copy)]
enum Lex {
    Normal,
    String { key: bool, start: usize },
    Atom { start: usize },
}

pub struct Parser {
    limits: Limits,
    offset: usize,
    total: usize,
    stack: Vec<Frame>,
    lex: Lex,
    token: Vec<u8>,
    events: Vec<Event>,
    root_done: bool,
    failed: bool,
}

impl Parser {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            offset: 0,
            total: 0,
            stack: Vec::new(),
            lex: Lex::Normal,
            token: Vec::new(),
            events: Vec::new(),
            root_done: false,
            failed: false,
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Event>, ParseError> {
        if self.failed {
            return Err(self.error("parser is failed"));
        }
        if input.len() > self.limits.max_input_size.saturating_sub(self.total) {
            return self.fail("input limit exceeded");
        }
        self.total += input.len();
        for &byte in input {
            self.consume(byte)?;
            self.offset += 1;
        }
        Ok(std::mem::take(&mut self.events))
    }

    pub fn finish(&mut self) -> Result<Vec<Event>, ParseError> {
        if self.failed {
            return Err(self.error("parser is failed"));
        }
        if matches!(self.lex, Lex::Atom { .. }) {
            self.finish_atom()?;
        } else if matches!(self.lex, Lex::String { .. }) {
            return self.fail("unterminated string");
        }
        if !self.stack.is_empty() || !self.root_done {
            return self.fail("unexpected end of input");
        }
        Ok(std::mem::take(&mut self.events))
    }

    fn error(&self, message: &str) -> ParseError {
        ParseError {
            offset: self.offset,
            message: message.into(),
        }
    }

    fn fail<T>(&mut self, message: &str) -> Result<T, ParseError> {
        self.failed = true;
        Err(self.error(message))
    }

    fn frame(&self) -> Option<Frame> {
        self.stack.last().copied()
    }

    fn value_done(&mut self) {
        match self.stack.last_mut() {
            Some(frame @ (Frame::ArrayFirst | Frame::ArrayValue)) => *frame = Frame::ArrayComma,
            Some(Frame::ObjectValue) => *self.stack.last_mut().unwrap() = Frame::ObjectComma,
            None => self.root_done = true,
            _ => {}
        }
    }

    fn begin_value(&mut self, byte: u8) -> Result<(), ParseError> {
        match byte {
            b'"' => {
                self.lex = Lex::String {
                    key: false,
                    start: self.offset,
                };
                self.token.clear();
                self.token.push(byte);
            }
            b'{' | b'[' => {
                if self.stack.len() >= self.limits.max_depth {
                    return self.fail("depth limit exceeded");
                }
                self.value_done();
                self.stack.push(if byte == b'{' {
                    Frame::ObjectFirst
                } else {
                    Frame::ArrayFirst
                });
                self.events.push(if byte == b'{' {
                    Event::StartObject
                } else {
                    Event::StartArray
                });
            }
            b',' | b']' | b'}' | b':' => return self.fail("unexpected punctuation"),
            _ => {
                self.lex = Lex::Atom { start: self.offset };
                self.token.clear();
                self.token.push(byte);
            }
        }
        Ok(())
    }

    fn consume(&mut self, byte: u8) -> Result<(), ParseError> {
        match self.lex {
            Lex::String { key, start } => {
                if self.token.len() >= self.limits.max_token_size {
                    return self.fail("token limit exceeded");
                }
                self.token.push(byte);
                let escaped = self.token.len() >= 2
                    && self.token[self.token.len() - 2] == b'\\'
                    && self.token[..self.token.len() - 2]
                        .iter()
                        .rev()
                        .take_while(|&&b| b == b'\\')
                        .count()
                        % 2
                        == 0;
                if byte == b'"' && !escaped {
                    let raw = std::mem::take(&mut self.token);
                    let decoded = match serde_json::from_slice::<String>(&raw) {
                        Ok(value) => value,
                        Err(_) => return self.fail_at("invalid string", start),
                    };
                    self.lex = Lex::Normal;
                    if key {
                        self.events.push(Event::Key(decoded));
                        *self.stack.last_mut().unwrap() = Frame::ObjectColon;
                    } else {
                        self.events.push(Event::String(decoded));
                        self.value_done();
                    }
                }
                Ok(())
            }
            Lex::Atom { .. } => {
                if byte.is_ascii_whitespace() || matches!(byte, b',' | b']' | b'}') {
                    self.finish_atom()?;
                    self.consume(byte)
                } else {
                    if self.token.len() >= self.limits.max_token_size {
                        return self.fail("token limit exceeded");
                    }
                    self.token.push(byte);
                    Ok(())
                }
            }
            Lex::Normal => {
                if byte.is_ascii_whitespace() {
                    return Ok(());
                }
                if self.root_done && self.stack.is_empty() {
                    return self.fail("trailing data");
                }
                match self.frame() {
                    Some(Frame::ArrayComma) => {
                        if byte == b',' {
                            *self.stack.last_mut().unwrap() = Frame::ArrayValue;
                            return Ok(());
                        }
                        if byte == b']' {
                            self.stack.pop();
                            self.events.push(Event::EndArray);
                            self.value_done();
                            return Ok(());
                        }
                        return self.fail("expected comma or closing bracket");
                    }
                    Some(Frame::ObjectComma) => {
                        if byte == b',' {
                            *self.stack.last_mut().unwrap() = Frame::ObjectKey;
                            return Ok(());
                        }
                        if byte == b'}' {
                            self.stack.pop();
                            self.events.push(Event::EndObject);
                            self.value_done();
                            return Ok(());
                        }
                        return self.fail("expected comma or closing brace");
                    }
                    Some(Frame::ObjectColon) => {
                        if byte != b':' {
                            return self.fail("expected colon");
                        }
                        *self.stack.last_mut().unwrap() = Frame::ObjectValue;
                        return Ok(());
                    }
                    Some(Frame::ObjectFirst | Frame::ObjectKey) => {
                        if byte == b'}' && matches!(self.frame(), Some(Frame::ObjectFirst)) {
                            self.stack.pop();
                            self.events.push(Event::EndObject);
                            self.value_done();
                            return Ok(());
                        }
                        if byte != b'"' {
                            return self.fail("expected object key");
                        }
                        self.lex = Lex::String {
                            key: true,
                            start: self.offset,
                        };
                        self.token.clear();
                        self.token.push(byte);
                        return Ok(());
                    }
                    Some(Frame::ArrayFirst) if byte == b']' => {
                        self.stack.pop();
                        self.events.push(Event::EndArray);
                        self.value_done();
                        return Ok(());
                    }
                    _ => {}
                }
                self.begin_value(byte)
            }
        }
    }

    fn fail_at<T>(&mut self, message: &str, offset: usize) -> Result<T, ParseError> {
        self.failed = true;
        Err(ParseError {
            offset,
            message: message.into(),
        })
    }

    fn finish_atom(&mut self) -> Result<(), ParseError> {
        let (start, _) = match self.lex {
            Lex::Atom { start } => (start, ()),
            _ => return Ok(()),
        };
        let raw = match std::str::from_utf8(&self.token) {
            Ok(value) => value.to_owned(),
            Err(_) => return self.fail_at("invalid token", start),
        };
        let event = match raw.as_str() {
            "true" => Event::Bool(true),
            "false" => Event::Bool(false),
            "null" => Event::Null,
            _ if serde_json::from_str::<serde_json::Number>(&raw).is_ok() => Event::Number(raw),
            _ => return self.fail_at("invalid value", start),
        };
        self.token.clear();
        self.lex = Lex::Normal;
        self.events.push(event);
        self.value_done();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_chunks(input: &[u8], split: usize) -> Result<Vec<Event>, ParseError> {
        let mut parser = Parser::new(Limits::default());
        let mut events = parser.feed(&input[..split])?;
        events.extend(parser.feed(&input[split..])?);
        events.extend(parser.finish()?);
        Ok(events)
    }

    #[test]
    fn every_chunk_boundary_preserves_events() {
        let input = br#"{"a":[1,true,"x\n",{"b":null}],"n":-1.25e+2}"#;
        let expected = parse_chunks(input, input.len()).unwrap();
        for split in 0..=input.len() {
            assert_eq!(
                parse_chunks(input, split).unwrap(),
                expected,
                "split at {split}"
            );
        }
        assert_eq!(expected[0], Event::StartObject);
        assert_eq!(expected[1], Event::Key("a".into()));
    }

    #[test]
    fn rejects_malformed_values_and_trailing_commas() {
        for input in [
            b"[1,]".as_slice(),
            b"{\"a\":}",
            b"01",
            b"truex",
            b"\"bad\\x\"",
            b"[1 2]",
        ] {
            for split in 0..=input.len() {
                let mut parser = Parser::new(Limits::default());
                let first = parser.feed(&input[..split]);
                let second = first.ok().and_then(|_| parser.feed(&input[split..]).ok());
                if second.is_some() {
                    assert!(parser.finish().is_err(), "accepted {:?}", input);
                }
            }
        }
    }

    #[test]
    fn enforces_limits() {
        let limits = Limits {
            max_depth: 1,
            max_token_size: 3,
            max_input_size: 5,
        };
        let mut parser = Parser::new(limits);
        assert!(parser.feed(b"[[").is_err());
        let mut parser = Parser::new(Limits {
            max_depth: 8,
            max_token_size: 3,
            max_input_size: 8,
        });
        assert!(parser.feed(br#""long""#).is_err());
        let mut parser = Parser::new(Limits {
            max_depth: 8,
            max_token_size: 8,
            max_input_size: 2,
        });
        assert!(parser.feed(b"true").is_err());
    }
}
