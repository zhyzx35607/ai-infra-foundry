use std::collections::BTreeMap;
use std::fmt;

pub const MAX_JSON_DEPTH: usize = 64;
pub const MAX_JSON_VALUES: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for JsonError {}

pub fn parse(bytes: &[u8]) -> Result<JsonValue, JsonError> {
    let mut parser = Parser {
        bytes,
        offset: 0,
        values_parsed: 0,
    };
    parser.skip_whitespace();
    let value = parser.parse_value(0)?;
    parser.skip_whitespace();
    if parser.offset != bytes.len() {
        return Err(parser.error("unexpected bytes after JSON value"));
    }
    Ok(value)
}

pub fn pretty(value: &JsonValue) -> String {
    let mut output = String::new();
    write_pretty(value, 0, &mut output);
    output
}

impl JsonValue {
    pub fn object(entries: impl IntoIterator<Item = (String, JsonValue)>) -> Self {
        Self::Object(entries.into_iter().collect())
    }

    pub fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }

    pub fn number(value: impl ToString) -> Self {
        Self::Number(value.to_string())
    }

    pub fn optional_number<T: ToString>(value: Option<T>) -> Self {
        match value {
            Some(number) => Self::number(number),
            None => Self::Null,
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    offset: usize,
    values_parsed: usize,
}

impl Parser<'_> {
    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("JSON nesting limit exceeded"));
        }
        self.values_parsed += 1;
        if self.values_parsed > MAX_JSON_VALUES {
            return Err(self.error("JSON value count limit exceeded"));
        }
        match self.peek() {
            Some(b'n') => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b't') => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Number),
            Some(_) => Err(self.error("expected a JSON value")),
            None => Err(self.error("unexpected end of input")),
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.offset += 1;
        self.skip_whitespace();
        let mut values = Vec::new();
        if self.consume(b']') {
            return Ok(JsonValue::Array(values));
        }
        loop {
            values.push(self.parse_value(depth)?);
            self.skip_whitespace();
            if self.consume(b']') {
                break;
            }
            if !self.consume(b',') {
                return Err(self.error("expected ',' or ']' in array"));
            }
            self.skip_whitespace();
        }
        Ok(JsonValue::Array(values))
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.offset += 1;
        self.skip_whitespace();
        let mut values = BTreeMap::new();
        if self.consume(b'}') {
            return Ok(JsonValue::Object(values));
        }
        loop {
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a string object key"));
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            if !self.consume(b':') {
                return Err(self.error("expected ':' after object key"));
            }
            self.skip_whitespace();
            let value = self.parse_value(depth)?;
            if values.insert(key, value).is_some() {
                return Err(self.error("duplicate object key"));
            }
            self.skip_whitespace();
            if self.consume(b'}') {
                break;
            }
            if !self.consume(b',') {
                return Err(self.error("expected ',' or '}' in object"));
            }
            self.skip_whitespace();
        }
        Ok(JsonValue::Object(values))
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.offset += 1;
        let mut result = String::new();
        let mut chunk_start = self.offset;
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.push_utf8(chunk_start, &mut result)?;
                    self.offset += 1;
                    return Ok(result);
                }
                Some(b'\\') => {
                    self.push_utf8(chunk_start, &mut result)?;
                    self.offset += 1;
                    let escaped = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{0008}',
                        Some(b'f') => '\u{000c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        Some(b'u') => {
                            self.offset += 1;
                            let first = self.parse_hex_quad()?;
                            let scalar = if (0xd800..=0xdbff).contains(&first) {
                                if self.bytes.get(self.offset..self.offset + 2) != Some(b"\\u") {
                                    return Err(self.error("high surrogate lacks a low surrogate"));
                                }
                                self.offset += 2;
                                let second = self.parse_hex_quad()?;
                                if !(0xdc00..=0xdfff).contains(&second) {
                                    return Err(self.error("invalid low surrogate"));
                                }
                                0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                            } else if (0xdc00..=0xdfff).contains(&first) {
                                return Err(self.error("unexpected low surrogate"));
                            } else {
                                first
                            };
                            result.push(
                                char::from_u32(scalar)
                                    .ok_or_else(|| self.error("invalid Unicode scalar"))?,
                            );
                            chunk_start = self.offset;
                            continue;
                        }
                        Some(_) => return Err(self.error("invalid string escape")),
                        None => return Err(self.error("unterminated string escape")),
                    };
                    self.offset += 1;
                    result.push(escaped);
                    chunk_start = self.offset;
                }
                Some(byte) if byte < 0x20 => {
                    return Err(self.error("unescaped control byte in string"))
                }
                Some(_) => self.offset += 1,
                None => return Err(self.error("unterminated string")),
            }
        }
    }

    fn parse_hex_quad(&mut self) -> Result<u32, JsonError> {
        let mut value = 0;
        for _ in 0..4 {
            let digit = self
                .peek()
                .and_then(|byte| (byte as char).to_digit(16))
                .ok_or_else(|| self.error("invalid Unicode escape"))?;
            value = (value << 4) | digit;
            self.offset += 1;
        }
        Ok(value)
    }

    fn parse_number(&mut self) -> Result<String, JsonError> {
        let start = self.offset;
        self.consume(b'-');
        match self.peek() {
            Some(b'0') => {
                self.offset += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(self.error("leading zero in number"));
                }
            }
            Some(b'1'..=b'9') => {
                self.offset += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.offset += 1;
                }
            }
            _ => return Err(self.error("invalid number")),
        }
        if self.consume(b'.') {
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("fraction requires a digit"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.offset += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.offset += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.offset += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.error("exponent requires a digit"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.offset += 1;
            }
        }
        Ok(String::from_utf8_lossy(&self.bytes[start..self.offset]).into_owned())
    }

    fn expect_literal(&mut self, literal: &[u8]) -> Result<(), JsonError> {
        if self.bytes.get(self.offset..self.offset + literal.len()) == Some(literal) {
            self.offset += literal.len();
            Ok(())
        } else {
            Err(self.error("invalid JSON literal"))
        }
    }

    fn push_utf8(&self, start: usize, result: &mut String) -> Result<(), JsonError> {
        let text = std::str::from_utf8(&self.bytes[start..self.offset])
            .map_err(|_| self.error("invalid UTF-8 in string"))?;
        result.push_str(text);
        Ok(())
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.offset += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.offset).copied()
    }

    fn consume(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.offset += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, message: &str) -> JsonError {
        JsonError {
            offset: self.offset,
            message: message.into(),
        }
    }
}

fn write_pretty(value: &JsonValue, depth: usize, output: &mut String) {
    match value {
        JsonValue::Null => output.push_str("null"),
        JsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
        JsonValue::Number(value) => output.push_str(value),
        JsonValue::String(value) => write_string(value, output),
        JsonValue::Array(values) => {
            if values.is_empty() {
                output.push_str("[]");
                return;
            }
            output.push_str("[\n");
            for (index, item) in values.iter().enumerate() {
                indent(depth + 1, output);
                write_pretty(item, depth + 1, output);
                if index + 1 != values.len() {
                    output.push(',');
                }
                output.push('\n');
            }
            indent(depth, output);
            output.push(']');
        }
        JsonValue::Object(values) => {
            if values.is_empty() {
                output.push_str("{}");
                return;
            }
            output.push_str("{\n");
            for (index, (key, item)) in values.iter().enumerate() {
                indent(depth + 1, output);
                write_string(key, output);
                output.push_str(": ");
                write_pretty(item, depth + 1, output);
                if index + 1 != values.len() {
                    output.push(',');
                }
                output.push('\n');
            }
            indent(depth, output);
            output.push('}');
        }
    }
}

fn indent(depth: usize, output: &mut String) {
    for _ in 0..depth * 2 {
        output.push(' ');
    }
}

fn write_string(value: &str, output: &mut String) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{0008}' => output.push_str("\\b"),
            '\u{000c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            value if value <= '\u{001f}' => {
                output.push_str(&format!("\\u{:04x}", value as u32));
            }
            value => output.push(value),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_writes_unicode_with_stable_object_order() {
        let parsed = parse(br#"{"z":1,"a":"\ud83e\udd80\n"}"#).unwrap();
        assert_eq!(pretty(&parsed), "{\n  \"a\": \"🦀\\n\",\n  \"z\": 1\n}");
        assert_eq!(parse(pretty(&parsed).as_bytes()).unwrap(), parsed);
    }

    #[test]
    fn rejects_duplicate_keys_trailing_data_and_excessive_depth() {
        assert!(parse(br#"{"x":1,"x":2}"#).is_err());
        assert!(parse(b"true false").is_err());
        let nested = format!(
            "{}0{}",
            "[".repeat(MAX_JSON_DEPTH + 1),
            "]".repeat(MAX_JSON_DEPTH + 1)
        );
        assert!(parse(nested.as_bytes()).is_err());
    }
}
