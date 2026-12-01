use serde::Serialize;

const MAX_FIELD_NUMBER: u64 = (1 << 29) - 1;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_fields: usize,
    pub max_preview_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_depth: 16,
            max_fields: 100_000,
            max_preview_bytes: 32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Value {
    Varint {
        value: u64,
        span: Span,
    },
    Fixed32 {
        hex: String,
        span: Span,
    },
    Fixed64 {
        hex: String,
        span: Span,
    },
    Bytes {
        length: usize,
        preview_hex: String,
        truncated: bool,
        span: Span,
        fields: Option<Vec<Field>>,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct Field {
    pub number: u32,
    pub wire_type: u8,
    pub tag_span: Span,
    pub value: Value,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize)]
pub struct Error {
    pub kind: String,
    pub offset: usize,
    pub message: String,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}: {}", self.kind, self.offset, self.message)
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Serialize)]
pub struct Inspection {
    pub fields: Vec<Field>,
    pub bytes_read: usize,
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    limits: Limits,
    count: usize,
    max_depth: usize,
}
impl Parser<'_> {
    fn error(&self, kind: &str, offset: usize, message: impl Into<String>) -> Error {
        Error {
            kind: kind.into(),
            offset,
            message: message.into(),
        }
    }
    fn varint(&mut self) -> Result<u64, Error> {
        let start = self.pos;
        let mut value = 0u64;
        for i in 0..10 {
            let Some(&byte) = self.data.get(self.pos) else {
                return Err(self.error(
                    "truncated_varint",
                    self.pos,
                    "input ended before varint terminator",
                ));
            };
            self.pos += 1;
            if i == 9 && byte > 1 {
                return Err(self.error(
                    "varint_overflow",
                    start,
                    "tenth varint byte exceeds one-bit payload",
                ));
            }
            value |= u64::from(byte & 0x7f) << (i * 7);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(self.error("varint_overflow", start, "varint exceeds ten bytes"))
    }
    fn message(&mut self, depth: usize) -> Result<Vec<Field>, Error> {
        if depth > self.max_depth {
            return Err(self.error(
                "depth_limit",
                self.pos,
                "maximum nested message depth exceeded",
            ));
        }
        let mut fields = Vec::new();
        while self.pos < self.data.len() {
            let start = self.pos;
            let tag = self.varint()?;
            let tag_end = self.pos;
            let number = tag >> 3;
            let wire = (tag & 7) as u8;
            if number == 0 || number > MAX_FIELD_NUMBER {
                return Err(self.error(
                    "invalid_field_number",
                    start,
                    "field number must be in 1..=536870911",
                ));
            }
            if wire == 3 || wire == 4 {
                return Err(self.error(
                    "unsupported_wire_type",
                    start,
                    format!("group wire type {wire} is unsupported"),
                ));
            }
            if wire > 5 {
                return Err(self.error(
                    "unsupported_wire_type",
                    start,
                    format!("wire type {wire} is reserved"),
                ));
            }
            self.count += 1;
            if self.count > self.limits.max_fields {
                return Err(self.error("field_limit", start, "maximum field count exceeded"));
            }
            let value = match wire {
                0 => Value::Varint {
                    value: self.varint()?,
                    span: Span {
                        start: tag_end,
                        end: self.pos,
                    },
                },
                1 | 5 => {
                    let size = if wire == 1 { 8 } else { 4 };
                    let value_start = self.pos;
                    let Some(bytes) = self.data.get(self.pos..self.pos.saturating_add(size)) else {
                        return Err(self.error(
                            "truncated_fixed",
                            self.pos,
                            format!("fixed-width value requires {size} bytes"),
                        ));
                    };
                    self.pos += size;
                    let hex = to_hex(bytes);
                    let span = Span {
                        start: value_start,
                        end: self.pos,
                    };
                    if wire == 1 {
                        Value::Fixed64 { hex, span }
                    } else {
                        Value::Fixed32 { hex, span }
                    }
                }
                2 => {
                    let length_offset = self.pos;
                    let len = usize::try_from(self.varint()?).map_err(|_| {
                        self.error(
                            "invalid_length",
                            length_offset,
                            "length does not fit platform size",
                        )
                    })?;
                    let payload_start = self.pos;
                    let end = payload_start.checked_add(len).ok_or_else(|| {
                        self.error(
                            "invalid_length",
                            length_offset,
                            "declared payload length overflows",
                        )
                    })?;
                    if end > self.data.len() {
                        return Err(self.error(
                            "invalid_length",
                            length_offset,
                            format!(
                                "declared {len} payload bytes, only {} remain",
                                self.data.len() - payload_start
                            ),
                        ));
                    }
                    let payload = &self.data[payload_start..end];
                    let preview_len = payload.len().min(self.limits.max_preview_bytes);
                    self.pos = end;
                    let fields = if depth < self.max_depth && !payload.is_empty() {
                        match inspect_nested(payload, self.limits, depth + 1, &mut self.count) {
                            Some(nested) if !nested.is_empty() => Some(nested),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    Value::Bytes {
                        length: len,
                        preview_hex: to_hex(&payload[..preview_len]),
                        truncated: preview_len < len,
                        span: Span {
                            start: payload_start,
                            end,
                        },
                        fields,
                    }
                }
                _ => unreachable!(),
            };
            fields.push(Field {
                number: number as u32,
                wire_type: wire,
                tag_span: Span {
                    start,
                    end: tag_end,
                },
                value,
                span: Span {
                    start,
                    end: self.pos,
                },
            });
        }
        Ok(fields)
    }
}

// Nested inspection is best-effort: arbitrary bytes often resemble tags. It runs only on a
// length-delimited payload, shares the global field budget, and never changes outer framing.
fn inspect_nested(
    data: &[u8],
    limits: Limits,
    depth: usize,
    count: &mut usize,
) -> Option<Vec<Field>> {
    let mut parser = Parser {
        data,
        pos: 0,
        limits,
        count: *count,
        max_depth: limits.max_depth,
    };
    let fields = parser.message(depth).ok()?;
    *count = parser.count;
    Some(fields)
}
fn to_hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

pub fn inspect(data: &[u8], limits: Limits) -> Result<Inspection, Error> {
    if data.len() > limits.max_bytes {
        return Err(Error {
            kind: "byte_limit".into(),
            offset: limits.max_bytes,
            message: "input exceeds configured byte limit".into(),
        });
    }
    let mut parser = Parser {
        data,
        pos: 0,
        limits,
        count: 0,
        max_depth: limits.max_depth,
    };
    let fields = parser.message(0)?;
    Ok(Inspection {
        fields,
        bytes_read: parser.pos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_values_nested_payloads_and_offsets() {
        let got = inspect(&[8, 150, 1, 18, 2, 8, 7, 29, 1, 2, 3, 4], Limits::default()).unwrap();
        assert_eq!(got.fields.len(), 3);
        assert_eq!(got.fields[0].span, Span { start: 0, end: 3 });
        assert!(
            matches!(&got.fields[1].value, Value::Bytes { fields: Some(n), .. } if n.len() == 1)
        );
        assert!(matches!(got.fields[2].value, Value::Fixed32 { .. }));
    }
    #[test]
    fn rejects_malformed_boundaries_and_limits() {
        for (bytes, kind) in [
            (&[0x80][..], "truncated_varint"),
            (&[0][..], "invalid_field_number"),
            (&[10, 4, 1][..], "invalid_length"),
            (&[13, 1][..], "truncated_fixed"),
            (&[14][..], "unsupported_wire_type"),
        ] {
            assert_eq!(inspect(bytes, Limits::default()).unwrap_err().kind, kind);
        }
        assert_eq!(
            inspect(
                &[8, 1],
                Limits {
                    max_bytes: 1,
                    ..Limits::default()
                }
            )
            .unwrap_err()
            .kind,
            "byte_limit"
        );
        assert_eq!(
            inspect(
                &[8, 1, 16, 2],
                Limits {
                    max_fields: 1,
                    ..Limits::default()
                }
            )
            .unwrap_err()
            .kind,
            "field_limit"
        );
        let nested = [10, 2, 10, 0];
        assert_eq!(
            inspect(
                &nested,
                Limits {
                    max_depth: 0,
                    ..Limits::default()
                }
            )
            .unwrap()
            .fields
            .len(),
            1
        );
    }
}
