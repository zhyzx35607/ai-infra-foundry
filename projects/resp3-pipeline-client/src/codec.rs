use std::fmt;
use std::str;

const HARD_MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum RespValue {
    SimpleString(String),
    SimpleError(String),
    Integer(i64),
    BlobString(Vec<u8>),
    BlobError(Vec<u8>),
    Double(f64),
    Boolean(bool),
    Null,
    BigNumber(String),
    VerbatimString {
        format: [u8; 3],
        data: Vec<u8>,
    },
    Array(Vec<RespValue>),
    Map(Vec<(RespValue, RespValue)>),
    Set(Vec<RespValue>),
    Attribute {
        attributes: Vec<(RespValue, RespValue)>,
        value: Box<RespValue>,
    },
    Push(Vec<RespValue>),
}

#[derive(Clone, Debug)]
pub struct DecodeLimits {
    pub max_frame_bytes: usize,
    pub max_bulk_bytes: usize,
    pub max_elements: usize,
    pub max_depth: usize,
    pub max_line_bytes: usize,
}

impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 16 * 1024 * 1024,
            max_bulk_bytes: 8 * 1024 * 1024,
            max_elements: 1_000_000,
            max_depth: 64,
            max_line_bytes: 64 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    FrameTooLarge { limit: usize },
    BulkTooLarge { length: usize, limit: usize },
    TooManyElements { limit: usize },
    NestingTooDeep { limit: usize },
    LineTooLong { limit: usize },
    UnsupportedStream { marker: u8 },
    InvalidSyntax(&'static str),
    InvalidUtf8,
    InvalidNumber,
    InvalidDouble,
    AllocationFailed,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FrameTooLarge { limit } => write!(f, "RESP frame exceeds {limit} bytes"),
            Self::BulkTooLarge { length, limit } => {
                write!(f, "RESP bulk length {length} exceeds {limit} bytes")
            }
            Self::TooManyElements { limit } => {
                write!(f, "RESP value exceeds the {limit}-element limit")
            }
            Self::NestingTooDeep { limit } => {
                write!(f, "RESP nesting exceeds the {limit}-level limit")
            }
            Self::LineTooLong { limit } => write!(f, "RESP line exceeds {limit} bytes"),
            Self::UnsupportedStream { marker } => {
                write!(
                    f,
                    "streamed RESP form beginning with 0x{marker:02x} is unsupported"
                )
            }
            Self::InvalidSyntax(reason) => write!(f, "invalid RESP syntax: {reason}"),
            Self::InvalidUtf8 => f.write_str("RESP simple string is not valid UTF-8"),
            Self::InvalidNumber => f.write_str("invalid RESP integer or length"),
            Self::InvalidDouble => f.write_str("invalid RESP double"),
            Self::AllocationFailed => f.write_str("could not allocate RESP container"),
        }
    }
}

impl std::error::Error for DecodeError {}

pub struct RespDecoder {
    limits: DecodeLimits,
    buffer: Vec<u8>,
    cursor: usize,
}

impl RespDecoder {
    pub fn new(mut limits: DecodeLimits) -> Self {
        // Recursive parsing remains safe even if callers choose a very large configured depth.
        limits.max_depth = limits.max_depth.min(HARD_MAX_DEPTH);
        Self {
            limits,
            buffer: Vec::new(),
            cursor: 0,
        }
    }

    /// Appends input while bounding the entire unconsumed buffer by `max_frame_bytes`.
    /// Call `decode` between feeds when a stream may contain several frames.
    pub fn feed(&mut self, input: &[u8]) -> Result<(), DecodeError> {
        let buffered = self.buffered_len();
        let total = buffered
            .checked_add(input.len())
            .ok_or(DecodeError::FrameTooLarge {
                limit: self.limits.max_frame_bytes,
            })?;
        if total > self.limits.max_frame_bytes {
            return Err(DecodeError::FrameTooLarge {
                limit: self.limits.max_frame_bytes,
            });
        }

        if self.cursor != 0 {
            self.buffer.copy_within(self.cursor.., 0);
            self.buffer.truncate(buffered);
            self.cursor = 0;
        }
        self.buffer
            .try_reserve(input.len())
            .map_err(|_| DecodeError::AllocationFailed)?;
        self.buffer.extend_from_slice(input);
        Ok(())
    }

    pub fn decode(&mut self) -> Result<Option<RespValue>, DecodeError> {
        if self.cursor == self.buffer.len() {
            self.buffer.clear();
            self.cursor = 0;
            return Ok(None);
        }

        let start = self.cursor;
        let mut position = start;
        let mut state = ParseState {
            frame_start: start,
            elements: 0,
        };
        match parse_value(&self.buffer, &mut position, 0, &self.limits, &mut state) {
            Ok(value) => {
                self.cursor = position;
                if self.cursor == self.buffer.len() {
                    self.buffer.clear();
                    self.cursor = 0;
                } else if self.cursor >= 4096 && self.cursor * 2 >= self.buffer.len() {
                    let remaining = self.buffer.len() - self.cursor;
                    self.buffer.copy_within(self.cursor.., 0);
                    self.buffer.truncate(remaining);
                    self.cursor = 0;
                }
                Ok(Some(value))
            }
            Err(ParseFailure::NeedMore) => Ok(None),
            Err(ParseFailure::Error(error)) => Err(error),
        }
    }

    pub fn buffered_len(&self) -> usize {
        self.buffer.len() - self.cursor
    }
}

struct ParseState {
    frame_start: usize,
    elements: usize,
}

enum ParseFailure {
    NeedMore,
    Error(DecodeError),
}

type ParseResult<T> = Result<T, ParseFailure>;

impl From<DecodeError> for ParseFailure {
    fn from(value: DecodeError) -> Self {
        Self::Error(value)
    }
}

fn parse_value(
    input: &[u8],
    position: &mut usize,
    depth: usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<RespValue> {
    if depth > limits.max_depth {
        return Err(DecodeError::NestingTooDeep {
            limit: limits.max_depth,
        }
        .into());
    }
    let marker = *input.get(*position).ok_or(ParseFailure::NeedMore)?;
    *position += 1;
    check_frame_size(*position, state, limits)?;

    match marker {
        b'+' => Ok(RespValue::SimpleString(parse_utf8_line(
            input, position, limits, state,
        )?)),
        b'-' => Ok(RespValue::SimpleError(parse_utf8_line(
            input, position, limits, state,
        )?)),
        b':' => {
            let line = read_line(input, position, limits, state)?;
            let number = parse_i64(line)?;
            Ok(RespValue::Integer(number))
        }
        b',' => {
            let line = read_line(input, position, limits, state)?;
            let text = str::from_utf8(line).map_err(|_| DecodeError::InvalidDouble)?;
            let value = match text {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                "nan" => f64::NAN,
                _ => text
                    .parse::<f64>()
                    .map_err(|_| DecodeError::InvalidDouble)?,
            };
            Ok(RespValue::Double(value))
        }
        b'#' => {
            let line = read_line(input, position, limits, state)?;
            match line {
                b"t" => Ok(RespValue::Boolean(true)),
                b"f" => Ok(RespValue::Boolean(false)),
                _ => Err(DecodeError::InvalidSyntax("boolean must be #t or #f").into()),
            }
        }
        b'_' => {
            if read_line(input, position, limits, state)?.is_empty() {
                Ok(RespValue::Null)
            } else {
                Err(DecodeError::InvalidSyntax("null must have an empty payload").into())
            }
        }
        b'(' => {
            let line = read_line(input, position, limits, state)?;
            validate_big_number(line)?;
            let value = str::from_utf8(line).map_err(|_| DecodeError::InvalidNumber)?;
            Ok(RespValue::BigNumber(value.to_owned()))
        }
        b'$' | b'!' | b'=' => parse_blob(input, position, marker, limits, state),
        b'*' | b'~' | b'>' => parse_sequence(input, position, marker, depth, limits, state),
        b'%' | b'|' => parse_pairs(input, position, marker, depth, limits, state),
        b'?' | b';' | b'.' => Err(DecodeError::UnsupportedStream { marker }.into()),
        _ => Err(DecodeError::InvalidSyntax("unknown type marker").into()),
    }
}

fn parse_blob(
    input: &[u8],
    position: &mut usize,
    marker: u8,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<RespValue> {
    let line = read_line(input, position, limits, state)?;
    let length = parse_length(line)?;
    if length == -1 && marker == b'$' {
        return Ok(RespValue::Null);
    }
    if length < 0 {
        return Err(DecodeError::InvalidSyntax("negative bulk length").into());
    }
    let length = usize::try_from(length).map_err(|_| DecodeError::InvalidNumber)?;
    if length > limits.max_bulk_bytes {
        return Err(DecodeError::BulkTooLarge {
            length,
            limit: limits.max_bulk_bytes,
        }
        .into());
    }
    let end = position
        .checked_add(length)
        .and_then(|end| end.checked_add(2))
        .ok_or(DecodeError::FrameTooLarge {
            limit: limits.max_frame_bytes,
        })?;
    if end - state.frame_start > limits.max_frame_bytes {
        return Err(DecodeError::FrameTooLarge {
            limit: limits.max_frame_bytes,
        }
        .into());
    }
    if end > input.len() {
        return Err(ParseFailure::NeedMore);
    }
    let body_end = *position + length;
    if input[body_end..end] != *b"\r\n" {
        return Err(DecodeError::InvalidSyntax("bulk value lacks CRLF terminator").into());
    }
    let body = &input[*position..body_end];
    *position = end;
    match marker {
        b'$' => Ok(RespValue::BlobString(body.to_vec())),
        b'!' => Ok(RespValue::BlobError(body.to_vec())),
        b'=' => {
            if body.len() < 4 || body[3] != b':' {
                return Err(DecodeError::InvalidSyntax(
                    "verbatim string must contain a three-byte format and colon",
                )
                .into());
            }
            let format = [body[0], body[1], body[2]];
            Ok(RespValue::VerbatimString {
                format,
                data: body[4..].to_vec(),
            })
        }
        _ => unreachable!("parse_blob is called only for blob markers"),
    }
}

fn parse_sequence(
    input: &[u8],
    position: &mut usize,
    marker: u8,
    depth: usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<RespValue> {
    let count = parse_count(read_line(input, position, limits, state)?)?;
    if count == -1 && marker == b'*' {
        return Ok(RespValue::Null);
    }
    if count < 0 {
        return Err(DecodeError::InvalidSyntax("negative aggregate length").into());
    }
    let count = usize::try_from(count).map_err(|_| DecodeError::InvalidNumber)?;
    reserve_elements(count, limits, state)?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| DecodeError::AllocationFailed)?;
    for _ in 0..count {
        values.push(parse_value(input, position, depth + 1, limits, state)?);
    }
    match marker {
        b'*' => Ok(RespValue::Array(values)),
        b'~' => Ok(RespValue::Set(values)),
        b'>' => Ok(RespValue::Push(values)),
        _ => unreachable!("parse_sequence is called only for sequence markers"),
    }
}

fn parse_pairs(
    input: &[u8],
    position: &mut usize,
    marker: u8,
    depth: usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<RespValue> {
    let pair_count = parse_count(read_line(input, position, limits, state)?)?;
    if pair_count < 0 {
        return Err(DecodeError::InvalidSyntax("negative pair count").into());
    }
    let pair_count = usize::try_from(pair_count).map_err(|_| DecodeError::InvalidNumber)?;
    let value_count = pair_count
        .checked_mul(2)
        .ok_or(DecodeError::TooManyElements {
            limit: limits.max_elements,
        })?;
    reserve_elements(value_count, limits, state)?;
    let mut pairs = Vec::new();
    pairs
        .try_reserve_exact(pair_count)
        .map_err(|_| DecodeError::AllocationFailed)?;
    for _ in 0..pair_count {
        let key = parse_value(input, position, depth + 1, limits, state)?;
        let value = parse_value(input, position, depth + 1, limits, state)?;
        pairs.push((key, value));
    }
    if marker == b'%' {
        Ok(RespValue::Map(pairs))
    } else {
        let value = parse_value(input, position, depth + 1, limits, state)?;
        Ok(RespValue::Attribute {
            attributes: pairs,
            value: Box::new(value),
        })
    }
}

fn parse_utf8_line(
    input: &[u8],
    position: &mut usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<String> {
    let line = read_line(input, position, limits, state)?;
    str::from_utf8(line)
        .map(str::to_owned)
        .map_err(|_| DecodeError::InvalidUtf8.into())
}

fn read_line<'a>(
    input: &'a [u8],
    position: &mut usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<&'a [u8]> {
    let start = *position;
    let mut index = start;
    while index < input.len() {
        check_frame_size(index + 1, state, limits)?;
        match input[index] {
            b'\r' => {
                if index + 1 == input.len() {
                    return Err(ParseFailure::NeedMore);
                }
                if input[index + 1] != b'\n' {
                    return Err(DecodeError::InvalidSyntax("CR is not followed by LF").into());
                }
                let line_len = index - start;
                if line_len > limits.max_line_bytes {
                    return Err(DecodeError::LineTooLong {
                        limit: limits.max_line_bytes,
                    }
                    .into());
                }
                *position = index + 2;
                check_frame_size(*position, state, limits)?;
                return Ok(&input[start..index]);
            }
            b'\n' => {
                return Err(DecodeError::InvalidSyntax("LF is not preceded by CR").into());
            }
            _ => {
                if index - start + 1 > limits.max_line_bytes {
                    return Err(DecodeError::LineTooLong {
                        limit: limits.max_line_bytes,
                    }
                    .into());
                }
            }
        }
        index += 1;
    }
    if input.len() - start > limits.max_line_bytes {
        return Err(DecodeError::LineTooLong {
            limit: limits.max_line_bytes,
        }
        .into());
    }
    Err(ParseFailure::NeedMore)
}

fn parse_i64(line: &[u8]) -> ParseResult<i64> {
    let text = str::from_utf8(line).map_err(|_| DecodeError::InvalidNumber)?;
    text.parse::<i64>()
        .map_err(|_| DecodeError::InvalidNumber.into())
}

fn parse_length(line: &[u8]) -> ParseResult<i64> {
    if line == b"?" {
        return Err(DecodeError::UnsupportedStream { marker: b'?' }.into());
    }
    parse_i64(line)
}

fn parse_count(line: &[u8]) -> ParseResult<i64> {
    if line == b"?" {
        return Err(DecodeError::UnsupportedStream { marker: b'?' }.into());
    }
    parse_i64(line)
}

fn validate_big_number(line: &[u8]) -> ParseResult<()> {
    if line == b"?" {
        return Err(DecodeError::UnsupportedStream { marker: b'?' }.into());
    }
    let digits = if line.first() == Some(&b'-') {
        &line[1..]
    } else {
        line
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(DecodeError::InvalidNumber.into());
    }
    Ok(())
}

fn reserve_elements(
    count: usize,
    limits: &DecodeLimits,
    state: &mut ParseState,
) -> ParseResult<()> {
    state.elements = state
        .elements
        .checked_add(count)
        .ok_or(DecodeError::TooManyElements {
            limit: limits.max_elements,
        })?;
    if state.elements > limits.max_elements {
        return Err(DecodeError::TooManyElements {
            limit: limits.max_elements,
        }
        .into());
    }
    Ok(())
}

fn check_frame_size(position: usize, state: &ParseState, limits: &DecodeLimits) -> ParseResult<()> {
    if position - state.frame_start > limits.max_frame_bytes {
        return Err(DecodeError::FrameTooLarge {
            limit: limits.max_frame_bytes,
        }
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DecodeError, DecodeLimits, RespDecoder, RespValue};

    #[test]
    fn fragmented_nested_resp3_values_decode_one_frame_at_a_time() {
        let mut decoder = RespDecoder::new(DecodeLimits::default());
        let frame = b"|1\r\n+ttl\r\n:9\r\n%1\r\n+name\r\n~2\r\n+ada\r\n+grace\r\n>2\r\n+invalidate\r\n$3\r\nkey\r\n";
        let mut decoded = Vec::new();
        for fragment in frame.chunks(3) {
            decoder.feed(fragment).unwrap();
            while let Some(value) = decoder.decode().unwrap() {
                decoded.push(value);
            }
        }
        assert_eq!(
            decoded,
            vec![
                RespValue::Attribute {
                    attributes: vec![(
                        RespValue::SimpleString("ttl".into()),
                        RespValue::Integer(9),
                    )],
                    value: Box::new(RespValue::Map(vec![(
                        RespValue::SimpleString("name".into()),
                        RespValue::Set(vec![
                            RespValue::SimpleString("ada".into()),
                            RespValue::SimpleString("grace".into()),
                        ]),
                    )])),
                },
                RespValue::Push(vec![
                    RespValue::SimpleString("invalidate".into()),
                    RespValue::BlobString(b"key".to_vec()),
                ])
            ]
        );
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn decodes_supported_scalar_variants() {
        let mut decoder = RespDecoder::new(DecodeLimits::default());
        decoder
            .feed(
                b"+OK\r\n-ERR denied\r\n:42\r\n,3.5\r\n#t\r\n#f\r\n_\r\n(12345678901234567890\r\n$3\r\nfoo\r\n$-1\r\n!3\r\nbad\r\n=7\r\ntxt:abc\r\n",
            )
            .unwrap();
        let mut decoded = Vec::new();
        while let Some(value) = decoder.decode().unwrap() {
            decoded.push(value);
        }
        assert_eq!(
            decoded,
            vec![
                RespValue::SimpleString("OK".into()),
                RespValue::SimpleError("ERR denied".into()),
                RespValue::Integer(42),
                RespValue::Double(3.5),
                RespValue::Boolean(true),
                RespValue::Boolean(false),
                RespValue::Null,
                RespValue::BigNumber("12345678901234567890".into()),
                RespValue::BlobString(b"foo".to_vec()),
                RespValue::Null,
                RespValue::BlobError(b"bad".to_vec()),
                RespValue::VerbatimString {
                    format: *b"txt",
                    data: b"abc".to_vec(),
                },
            ]
        );
    }

    #[test]
    fn rejects_streamed_forms_and_declared_oversize_before_body_arrives() {
        let mut decoder = RespDecoder::new(DecodeLimits {
            max_frame_bytes: 128,
            max_bulk_bytes: 4,
            ..DecodeLimits::default()
        });
        for frame in [b"$?\r\n".as_slice(), b"*?\r\n", b";3\r\nabc\r\n", b".\r\n"] {
            decoder.feed(frame).unwrap();
            assert!(matches!(
                decoder.decode(),
                Err(DecodeError::UnsupportedStream { .. })
            ));
            decoder = RespDecoder::new(DecodeLimits {
                max_frame_bytes: 128,
                max_bulk_bytes: 4,
                ..DecodeLimits::default()
            });
        }
        decoder.feed(b"$5\r\n").unwrap();
        assert_eq!(
            decoder.decode().unwrap_err(),
            DecodeError::BulkTooLarge {
                length: 5,
                limit: 4,
            }
        );
    }

    #[test]
    fn validates_terminators_and_preserves_following_frame() {
        let mut decoder = RespDecoder::new(DecodeLimits::default());
        decoder.feed(b"+OK\r\n:42\r\n").unwrap();
        assert_eq!(
            decoder.decode().unwrap(),
            Some(RespValue::SimpleString("OK".into()))
        );
        assert_eq!(decoder.decode().unwrap(), Some(RespValue::Integer(42)));
        decoder.feed(b"$1\r\nx!\n").unwrap();
        assert!(matches!(
            decoder.decode(),
            Err(DecodeError::InvalidSyntax(_))
        ));
    }
}
