use serde::Serialize;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_input_bytes: usize,
    pub max_depth: usize,
    pub max_fields: usize,
    pub max_payload_bytes: usize,
    pub recursive: bool,
    pub max_summary_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 16 * 1024 * 1024,
            max_depth: 64,
            max_fields: 1_000_000,
            max_payload_bytes: 8 * 1024 * 1024,
            recursive: false,
            max_summary_bytes: 32,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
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
    Fixed64 {
        value: String,
        span: Span,
    },
    Bytes {
        length: usize,
        hex: String,
        omitted_bytes: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        fields: Option<Vec<Field>>,
        span: Span,
    },
    Group {
        fields: Vec<Field>,
        span: Span,
    },
    Fixed32 {
        value: String,
        span: Span,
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
pub struct Diagnostic {
    pub kind: String,
    pub offset: usize,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Inspection {
    pub fields: Vec<Field>,
    pub diagnostics: Vec<Diagnostic>,
    pub bytes_read: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectError {
    pub kind: String,
    pub offset: usize,
    pub message: String,
}

impl std::fmt::Display for InspectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}: {}", self.kind, self.offset, self.message)
    }
}
impl std::error::Error for InspectError {}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    limits: Limits,
    fields: usize,
}

impl<'a> Parser<'a> {
    fn error(&self, kind: &str, offset: usize, msg: impl Into<String>) -> InspectError {
        InspectError {
            kind: kind.into(),
            offset,
            message: msg.into(),
        }
    }
    fn varint(&mut self) -> Result<u64, InspectError> {
        let start = self.pos;
        let mut result = 0u64;
        for i in 0..10 {
            let Some(&b) = self.data.get(self.pos) else {
                return Err(self.error(
                    "truncated_varint",
                    self.pos,
                    "input ended before varint terminator",
                ));
            };
            self.pos += 1;
            if i == 9 && b > 1 {
                return Err(self.error(
                    "varint_overflow",
                    start,
                    "tenth varint byte exceeds one-bit payload",
                ));
            }
            result |= u64::from(b & 0x7f) << (i * 7);
            if b & 0x80 == 0 {
                return Ok(result);
            }
        }
        Err(self.error("varint_overflow", start, "varint exceeds ten bytes"))
    }
    fn fields(&mut self, depth: usize, end_group: Option<u32>) -> Result<Vec<Field>, InspectError> {
        if depth > self.limits.max_depth.min(256) {
            return Err(self.error(
                "nesting_limit",
                self.pos,
                "maximum group nesting depth exceeded",
            ));
        }
        let mut fields = Vec::new();
        while self.pos < self.data.len() {
            let start = self.pos;
            let tag = self.varint()?;
            let tag_end = self.pos;
            let raw_number = tag >> 3;
            let wire_type = (tag & 7) as u8;
            if raw_number == 0 || raw_number > 536_870_911 {
                return Err(self.error(
                    "invalid_field_number",
                    start,
                    "field number must be in 1..=536870911",
                ));
            }
            let number = raw_number as u32;
            if wire_type == 4 {
                if end_group == Some(number) {
                    return Ok(fields);
                }
                return Err(self.error(
                    "unexpected_end_group",
                    start,
                    "end-group tag has no matching start-group",
                ));
            }
            self.fields += 1;
            if self.fields > self.limits.max_fields {
                return Err(self.error("field_limit", start, "maximum field count exceeded"));
            }
            let value = match wire_type {
                0 => Value::Varint {
                    value: self.varint()?,
                    span: Span {
                        start: tag_end,
                        end: self.pos,
                    },
                },
                1 | 5 => {
                    let n = if wire_type == 1 { 8 } else { 4 };
                    let value_start = self.pos;
                    let Some(bytes) = self.data.get(self.pos..self.pos + n) else {
                        return Err(self.error(
                            "truncated_fixed",
                            self.pos,
                            format!("fixed-width value requires {n} bytes"),
                        ));
                    };
                    self.pos += n;
                    let hex = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
                    if wire_type == 1 {
                        Value::Fixed64 {
                            value: hex,
                            span: Span {
                                start: value_start,
                                end: self.pos,
                            },
                        }
                    } else {
                        Value::Fixed32 {
                            value: hex,
                            span: Span {
                                start: value_start,
                                end: self.pos,
                            },
                        }
                    }
                }
                2 => {
                    let len_offset = self.pos;
                    let len = usize::try_from(self.varint()?).map_err(|_| {
                        self.error(
                            "invalid_length",
                            len_offset,
                            "length does not fit platform size",
                        )
                    })?;
                    if len > self.limits.max_payload_bytes {
                        return Err(self.error(
                            "payload_limit",
                            len_offset,
                            "length-delimited payload exceeds configured limit",
                        ));
                    }
                    let payload_start = self.pos;
                    let Some(payload_end) = self.pos.checked_add(len) else {
                        return Err(self.error(
                            "invalid_length",
                            len_offset,
                            "payload end overflows",
                        ));
                    };
                    let Some(bytes) = self.data.get(self.pos..payload_end) else {
                        return Err(self.error(
                            "invalid_length",
                            len_offset,
                            "declared payload extends beyond input",
                        ));
                    };
                    let summary_len = len.min(self.limits.max_summary_bytes);
                    let hex = bytes[..summary_len]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    let fields = if self.limits.recursive {
                        let mut nested = Parser {
                            data: bytes,
                            pos: 0,
                            limits: self.limits,
                            fields: self.fields,
                        };
                        let parsed = nested.fields(0, None)?;
                        self.fields = nested.fields;
                        Some(parsed)
                    } else {
                        None
                    };
                    self.pos = payload_end;
                    Value::Bytes {
                        length: len,
                        hex,
                        omitted_bytes: len - summary_len,
                        fields,
                        span: Span {
                            start: payload_start,
                            end: self.pos,
                        },
                    }
                }
                3 => {
                    let group_start = self.pos;
                    let nested = self.fields(depth + 1, Some(number))?;
                    if self.pos == self.data.len() {
                        return Err(self.error(
                            "unterminated_group",
                            group_start,
                            "group has no matching end-group tag",
                        ));
                    }
                    Value::Group {
                        fields: nested,
                        span: Span {
                            start: group_start,
                            end: self.pos,
                        },
                    }
                }
                _ => {
                    return Err(self.error(
                        "invalid_wire_type",
                        start,
                        format!("wire type {wire_type} is reserved"),
                    ))
                }
            };
            fields.push(Field {
                number,
                wire_type,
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
        if let Some(number) = end_group {
            return Err(self.error(
                "unterminated_group",
                self.pos,
                format!("group {number} has no matching end-group tag"),
            ));
        }
        Ok(fields)
    }
}

pub fn inspect(data: &[u8], limits: Limits) -> Result<Inspection, InspectError> {
    if data.len() > limits.max_input_bytes {
        return Err(InspectError {
            kind: "input_limit".into(),
            offset: limits.max_input_bytes,
            message: "input exceeds configured byte limit".into(),
        });
    }
    let mut parser = Parser {
        data,
        pos: 0,
        limits,
        fields: 0,
    };
    let fields = parser.fields(0, None)?;
    Ok(Inspection {
        fields,
        diagnostics: Vec::new(),
        bytes_read: parser.pos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_all_wire_types_and_nested_group_spans() {
        let data = [
            8, 150, 1, 17, 1, 2, 3, 4, 5, 6, 7, 8, 26, 2, 0xaa, 0xbb, 35, 40, 7, 36, 45, 9, 10, 11,
            12,
        ];
        let got = inspect(&data, Limits::default()).unwrap();
        assert_eq!(got.fields.len(), 5);
        assert_eq!(got.fields[0].span.end, 3);
        assert!(matches!(got.fields[3].value, Value::Group { .. }));
        assert!(matches!(got.fields[4].value, Value::Fixed32 { .. }));
    }
    #[test]
    fn reports_precise_malformed_and_limit_errors() {
        assert_eq!(
            inspect(&[0x80], Limits::default()).unwrap_err().kind,
            "truncated_varint"
        );
        assert_eq!(
            inspect(
                &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2],
                Limits::default()
            )
            .unwrap_err()
            .kind,
            "varint_overflow"
        );
        assert_eq!(
            inspect(&[10, 5, 1], Limits::default()).unwrap_err().kind,
            "invalid_length"
        );
        let limits = Limits {
            max_depth: 0,
            ..Limits::default()
        };
        assert_eq!(
            inspect(&[11, 12], limits).unwrap_err().kind,
            "nesting_limit"
        );
    }

    #[test]
    fn rejects_bad_groups_tags_and_field_budgets() {
        assert_eq!(
            inspect(&[11, 20], Limits::default()).unwrap_err().kind,
            "unexpected_end_group"
        );
        assert_eq!(
            inspect(&[11], Limits::default()).unwrap_err().kind,
            "unterminated_group"
        );
        assert_eq!(
            inspect(&[0], Limits::default()).unwrap_err().kind,
            "invalid_field_number"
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
    }

    #[test]
    fn recursive_payloads_share_field_budget_and_reject_malformed_contents() {
        let recursive = Limits {
            recursive: true,
            max_fields: 1,
            ..Limits::default()
        };
        assert_eq!(
            inspect(&[10, 2, 8, 1], recursive).unwrap_err().kind,
            "field_limit"
        );

        let malformed = Limits {
            recursive: true,
            ..Limits::default()
        };
        assert_eq!(
            inspect(&[10, 1, 0], malformed).unwrap_err().kind,
            "invalid_field_number"
        );
    }
}
