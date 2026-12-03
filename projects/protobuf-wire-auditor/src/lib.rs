use serde::Serialize;

pub mod compat;
pub mod descriptor;

const MAX_FIELD_NUMBER: u64 = (1 << 29) - 1;
/// Absolute recursion limit for wire inspection, even when callers request a larger limit.
pub const MAX_INSPECTION_DEPTH: usize = 128;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_fields: usize,
    pub max_payload_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_depth: 16,
            max_fields: 100_000,
            max_payload_bytes: 8 * 1024 * 1024,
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
        span: Span,
    },
    Fixed64 {
        span: Span,
    },
    Bytes {
        length: usize,
        span: Span,
        fields: Option<Vec<Field>>,
    },
    Group {
        fields: Vec<Field>,
        end_tag: Span,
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
}

impl Parser<'_> {
    fn error(&self, kind: &str, offset: usize, message: impl Into<String>) -> Error {
        Error {
            kind: kind.into(),
            offset,
            message: message.into(),
        }
    }

    fn varint(&mut self, boundary: usize) -> Result<u64, Error> {
        let start = self.pos;
        let mut value = 0u64;
        for index in 0..10 {
            if self.pos >= boundary {
                return Err(self.error(
                    "truncated_varint",
                    self.pos,
                    "input ended before varint terminator",
                ));
            }
            let byte = self.data[self.pos];
            self.pos += 1;
            if index == 9 && byte > 1 {
                return Err(self.error(
                    "varint_overflow",
                    start,
                    "tenth varint byte exceeds one-bit payload",
                ));
            }
            value |= u64::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(self.error("varint_overflow", start, "varint exceeds ten bytes"))
    }

    fn fields(
        &mut self,
        boundary: usize,
        depth: usize,
        group: Option<u32>,
    ) -> Result<(Vec<Field>, Option<Span>), Error> {
        let mut fields = Vec::new();
        while self.pos < boundary {
            let start = self.pos;
            let tag = self.varint(boundary)?;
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
            if wire > 5 {
                return Err(self.error(
                    "unsupported_wire_type",
                    start,
                    format!("wire type {wire} is reserved"),
                ));
            }
            if wire == 4 {
                match group {
                    Some(expected) if u64::from(expected) == number => {
                        return Ok((
                            fields,
                            Some(Span {
                                start,
                                end: tag_end,
                            }),
                        ))
                    }
                    Some(expected) => {
                        return Err(self.error(
                            "mismatched_end_group",
                            start,
                            format!(
                                "end-group field {number} does not match open field {expected}"
                            ),
                        ))
                    }
                    None => {
                        return Err(self.error(
                            "unexpected_end_group",
                            start,
                            "end-group tag has no matching start-group",
                        ))
                    }
                }
            }
            self.count = self
                .count
                .checked_add(1)
                .ok_or_else(|| self.error("field_limit", start, "field counter overflow"))?;
            if self.count > self.limits.max_fields {
                return Err(self.error("field_limit", start, "maximum field count exceeded"));
            }
            let number = number as u32;
            let value = match wire {
                0 => Value::Varint {
                    value: self.varint(boundary)?,
                    span: Span {
                        start: tag_end,
                        end: self.pos,
                    },
                },
                1 | 5 => {
                    let size = if wire == 1 { 8 } else { 4 };
                    let end = self.pos.checked_add(size).ok_or_else(|| {
                        self.error("truncated_fixed", self.pos, "fixed-width offset overflow")
                    })?;
                    if end > boundary {
                        return Err(self.error(
                            "truncated_fixed",
                            self.pos,
                            format!("fixed-width value requires {size} bytes"),
                        ));
                    }
                    let span = Span {
                        start: self.pos,
                        end,
                    };
                    self.pos = end;
                    if wire == 1 {
                        Value::Fixed64 { span }
                    } else {
                        Value::Fixed32 { span }
                    }
                }
                2 => {
                    let length_offset = self.pos;
                    let length_u64 = self.varint(boundary)?;
                    let length = usize::try_from(length_u64).map_err(|_| {
                        self.error(
                            "invalid_length",
                            length_offset,
                            "length does not fit platform size",
                        )
                    })?;
                    if length > self.limits.max_payload_bytes {
                        return Err(self.error(
                            "payload_limit",
                            length_offset,
                            "length-delimited payload exceeds configured limit",
                        ));
                    }
                    let payload_start = self.pos;
                    let end = payload_start.checked_add(length).ok_or_else(|| {
                        self.error(
                            "invalid_length",
                            length_offset,
                            "declared payload length overflows",
                        )
                    })?;
                    if end > boundary {
                        return Err(self.error(
                            "truncated_length_delimited",
                            length_offset,
                            format!(
                                "declared {length} payload bytes, only {} remain",
                                boundary - payload_start
                            ),
                        ));
                    }
                    let nested = if length > 0 && depth < self.limits.max_depth {
                        let saved = self.pos;
                        let saved_count = self.count;
                        self.pos = payload_start;
                        let result = self.fields(end, depth + 1, None);
                        let fully_consumed = self.pos == end;
                        self.pos = saved;
                        match result {
                            Ok((nested_fields, None)) if fully_consumed => Some(nested_fields),
                            Ok(_) => {
                                self.count = saved_count;
                                None
                            }
                            Err(error)
                                if error.kind == "field_limit" || error.kind == "depth_limit" =>
                            {
                                return Err(error)
                            }
                            Err(_) => {
                                self.count = saved_count;
                                None
                            }
                        }
                    } else {
                        None
                    };
                    self.pos = end;
                    Value::Bytes {
                        length,
                        span: Span {
                            start: payload_start,
                            end,
                        },
                        fields: nested,
                    }
                }
                3 => {
                    if depth >= self.limits.max_depth {
                        return Err(self.error(
                            "depth_limit",
                            start,
                            "maximum nested message depth exceeded",
                        ));
                    }
                    let (nested, end_tag) = self.fields(boundary, depth + 1, Some(number))?;
                    let end_tag = end_tag.ok_or_else(|| {
                        self.error(
                            "unterminated_group",
                            self.pos,
                            format!("group field {number} has no end-group tag"),
                        )
                    })?;
                    Value::Group {
                        fields: nested,
                        end_tag,
                    }
                }
                _ => unreachable!(),
            };
            fields.push(Field {
                number,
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
        if let Some(number) = group {
            return Err(self.error(
                "unterminated_group",
                boundary,
                format!("group field {number} has no end-group tag"),
            ));
        }
        Ok((fields, None))
    }
}

pub fn inspect(data: &[u8], limits: Limits) -> Result<Inspection, Error> {
    if data.len() > limits.max_bytes {
        return Err(Error {
            kind: "byte_limit".into(),
            offset: limits.max_bytes,
            message: "input exceeds configured byte limit".into(),
        });
    }
    let limits = Limits {
        max_depth: limits.max_depth.min(MAX_INSPECTION_DEPTH),
        ..limits
    };
    let mut parser = Parser {
        data,
        pos: 0,
        limits,
        count: 0,
    };
    let (fields, end_tag) = parser.fields(data.len(), 0, None)?;
    debug_assert!(end_tag.is_none());
    Ok(Inspection {
        fields,
        bytes_read: parser.pos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits::default()
    }

    #[test]
    fn scans_all_wire_types_and_nested_groups() {
        let result = inspect(
            &[
                8, 150, 1, 17, 1, 2, 3, 4, 5, 6, 7, 8, 26, 2, 8, 7, 37, 1, 2, 3, 4, 43, 8, 1, 44,
            ],
            limits(),
        )
        .unwrap();
        assert_eq!(result.fields.len(), 5);
        assert!(matches!(
            result.fields[0].value,
            Value::Varint { value: 150, .. }
        ));
        assert!(matches!(result.fields[1].value, Value::Fixed64 { .. }));
        assert!(matches!(
            result.fields[2].value,
            Value::Bytes {
                fields: Some(_),
                ..
            }
        ));
        assert!(matches!(result.fields[3].value, Value::Fixed32 { .. }));
        assert!(matches!(result.fields[4].value, Value::Group { .. }));
    }

    #[test]
    fn reports_truncation_at_each_value_boundary() {
        for bytes in [
            &[8][..],
            &[8, 0x80][..],
            &[9, 1][..],
            &[13, 1, 2, 3][..],
            &[10][..],
            &[10, 2, 1][..],
        ] {
            assert!(inspect(bytes, limits()).is_err(), "accepted {bytes:?}");
        }
    }

    #[test]
    fn rejects_overflow_reserved_keys_and_bad_groups() {
        for bytes in [
            &[8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 2][..],
            &[14][..],
            &[12][..],
            &[11, 20][..],
            &[11][..],
        ] {
            assert!(inspect(bytes, limits()).is_err(), "accepted {bytes:?}");
        }
        assert_eq!(
            inspect(
                &[8, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 2],
                limits()
            )
            .unwrap_err()
            .kind,
            "varint_overflow"
        );
        assert_eq!(
            inspect(&[8, 0x80, 0x80], limits()).unwrap_err().kind,
            "truncated_varint"
        );
        assert_eq!(
            inspect(&[11, 20], limits()).unwrap_err().kind,
            "mismatched_end_group"
        );
    }

    #[test]
    fn enforces_all_resource_limits() {
        assert_eq!(
            inspect(
                &[8, 1],
                Limits {
                    max_bytes: 1,
                    ..limits()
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
                    ..limits()
                }
            )
            .unwrap_err()
            .kind,
            "field_limit"
        );
        assert_eq!(
            inspect(
                &[10, 1, 0],
                Limits {
                    max_payload_bytes: 0,
                    ..limits()
                }
            )
            .unwrap_err()
            .kind,
            "payload_limit"
        );
        assert_eq!(
            inspect(
                &[11, 12],
                Limits {
                    max_depth: 0,
                    ..limits()
                }
            )
            .unwrap_err()
            .kind,
            "depth_limit"
        );
    }

    #[test]
    fn caps_caller_requested_depth() {
        let mut wire = vec![11; MAX_INSPECTION_DEPTH + 1];
        wire.extend(std::iter::repeat_n(12, MAX_INSPECTION_DEPTH + 1));
        assert_eq!(
            inspect(
                &wire,
                Limits {
                    max_depth: usize::MAX,
                    ..limits()
                }
            )
            .unwrap_err()
            .kind,
            "depth_limit"
        );
    }

    #[test]
    fn discarded_nested_candidate_does_not_consume_outer_field_budget() {
        // The length-delimited payload begins with a valid nested field, then has an invalid
        // tag. It is opaque data, so its speculative partial field must not count toward the
        // two real top-level fields in the stream.
        let wire = [10, 3, 8, 1, 0, 16, 1];
        let result = inspect(
            &wire,
            Limits {
                max_fields: 2,
                ..limits()
            },
        )
        .unwrap();
        assert_eq!(result.fields.len(), 2);
    }
}
