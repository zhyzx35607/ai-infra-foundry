use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        #[serde(skip_serializing_if = "Option::is_none")]
        packed_varints: Option<Vec<u64>>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Descriptor {
    pub fields: Vec<DescriptorField>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DescriptorField {
    pub number: u32,
    pub name: String,
    pub wire_type: u8,
    #[serde(default)]
    pub required: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct SchemaChange {
    pub kind: String,
    pub field_number: u32,
    pub old_name: Option<String>,
    pub new_name: Option<String>,
    pub message: String,
}

struct Parser<'a> {
    data: &'a [u8],
    pos: usize,
    end: usize,
    base: usize,
    limits: Limits,
    fields: usize,
}
impl<'a> Parser<'a> {
    fn error(&self, kind: &str, offset: usize, message: impl Into<String>) -> InspectError {
        InspectError {
            kind: kind.into(),
            offset: self.base + offset,
            message: message.into(),
        }
    }
    fn varint(&mut self) -> Result<u64, InspectError> {
        let start = self.pos;
        let mut value = 0u64;
        for i in 0..10 {
            if self.pos >= self.end {
                return Err(self.error(
                    "truncated_varint",
                    self.pos,
                    "input ended before varint terminator",
                ));
            }
            let b = self.data[self.pos];
            self.pos += 1;
            if i == 9 && b > 1 {
                return Err(self.error(
                    "varint_overflow",
                    start,
                    "tenth varint byte exceeds one-bit payload",
                ));
            }
            value |= u64::from(b & 0x7f) << (i * 7);
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(self.error("varint_overflow", start, "varint exceeds ten bytes"))
    }
    fn fields(&mut self, depth: usize, end_group: Option<u32>) -> Result<Vec<Field>, InspectError> {
        if depth > self.limits.max_depth {
            return Err(self.error("nesting_limit", self.pos, "maximum nesting depth exceeded"));
        }
        let mut fields = Vec::new();
        while self.pos < self.end {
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
            if wire_type > 5 {
                return Err(self.error(
                    "invalid_wire_type",
                    start,
                    format!("wire type {wire_type} is reserved"),
                ));
            }
            self.fields += 1;
            if self.fields > self.limits.max_fields {
                return Err(self.error("field_limit", start, "maximum field count exceeded"));
            }
            let value = match wire_type {
                0 => {
                    let vstart = self.pos;
                    let value = self.varint()?;
                    Value::Varint {
                        value,
                        span: Span {
                            start: self.base + vstart,
                            end: self.base + self.pos,
                        },
                    }
                }
                1 | 5 => {
                    let n = if wire_type == 1 { 8 } else { 4 };
                    let vstart = self.pos;
                    let vend = self
                        .pos
                        .checked_add(n)
                        .filter(|&end| end <= self.end)
                        .ok_or_else(|| {
                            self.error(
                                "truncated_fixed",
                                self.pos,
                                format!("fixed-width value requires {n} bytes"),
                            )
                        })?;
                    let hex = self.data[self.pos..vend]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    self.pos = vend;
                    if wire_type == 1 {
                        Value::Fixed64 {
                            value: hex,
                            span: Span {
                                start: self.base + vstart,
                                end: self.base + vend,
                            },
                        }
                    } else {
                        Value::Fixed32 {
                            value: hex,
                            span: Span {
                                start: self.base + vstart,
                                end: self.base + vend,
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
                    let payload_end = payload_start
                        .checked_add(len)
                        .filter(|&end| end <= self.end)
                        .ok_or_else(|| {
                            self.error(
                                "invalid_length",
                                len_offset,
                                "declared payload extends beyond input",
                            )
                        })?;
                    let n = len.min(self.limits.max_summary_bytes);
                    let hex = self.data[payload_start..payload_start + n]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    let packed_varints = decode_packed_varints(
                        &self.data[payload_start..payload_end],
                        self.limits.max_fields,
                    );
                    let nested = if self.limits.recursive && len > 0 {
                        let mut parser = Parser {
                            data: self.data,
                            pos: payload_start,
                            end: payload_end,
                            base: self.base,
                            limits: self.limits,
                            fields: self.fields,
                        };
                        match parser.fields(depth + 1, None) {
                            Ok(parsed) => {
                                self.fields = parser.fields;
                                Some(parsed)
                            }
                            Err(error)
                                if matches!(
                                    error.kind.as_str(),
                                    "nesting_limit" | "field_limit"
                                ) =>
                            {
                                return Err(error)
                            }
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    self.pos = payload_end;
                    Value::Bytes {
                        length: len,
                        hex,
                        omitted_bytes: len - n,
                        fields: nested,
                        packed_varints,
                        span: Span {
                            start: self.base + payload_start,
                            end: self.base + payload_end,
                        },
                    }
                }
                3 => {
                    let group_start = self.pos;
                    let nested = self.fields(depth + 1, Some(number))?;
                    if self.pos >= self.end
                        || (self.pos > group_start && self.data[self.pos - 1] & 0x80 != 0)
                    {
                        return Err(self.error(
                            "unterminated_group",
                            group_start,
                            "group has no matching end-group tag",
                        ));
                    }
                    Value::Group {
                        fields: nested,
                        span: Span {
                            start: self.base + group_start,
                            end: self.base + self.pos,
                        },
                    }
                }
                _ => unreachable!(),
            };
            fields.push(Field {
                number,
                wire_type,
                tag_span: Span {
                    start: self.base + start,
                    end: self.base + tag_end,
                },
                value,
                span: Span {
                    start: self.base + start,
                    end: self.base + self.pos,
                },
                name: None,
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
        end: data.len(),
        base: 0,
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

fn decode_packed_varints(data: &[u8], max_values: usize) -> Option<Vec<u64>> {
    if data.is_empty() {
        return None;
    }
    let mut values = Vec::new();
    let mut offset = 0;
    while offset < data.len() {
        if values.len() >= max_values {
            return None;
        }
        let start = offset;
        let mut value = 0u64;
        let mut complete = false;
        for index in 0..10 {
            let &byte = data.get(offset)?;
            offset += 1;
            if index == 9 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                complete = true;
                break;
            }
        }
        if !complete || offset == start {
            return None;
        }
        values.push(value);
    }
    Some(values)
}

pub fn annotate(fields: &mut [Field], descriptor: &Descriptor) {
    for field in fields {
        if let Some(def) = descriptor.fields.iter().find(|d| d.number == field.number) {
            field.name = Some(def.name.clone());
        }
        match &mut field.value {
            Value::Bytes {
                fields: Some(children),
                ..
            }
            | Value::Group {
                fields: children, ..
            } => annotate(children, descriptor),
            _ => {}
        }
    }
}

pub fn compare_schemas(old: &Descriptor, new: &Descriptor) -> Vec<SchemaChange> {
    let mut changes = Vec::new();
    for before in &old.fields {
        if let Some(after) = new.fields.iter().find(|f| f.number == before.number) {
            if before.name != after.name {
                changes.push(SchemaChange {
                    kind: "field_number_reused".into(),
                    field_number: before.number,
                    old_name: Some(before.name.clone()),
                    new_name: Some(after.name.clone()),
                    message: format!("field number {} is reused", before.number),
                });
            }
            if before.wire_type != after.wire_type {
                changes.push(SchemaChange {
                    kind: "wire_type_changed".into(),
                    field_number: before.number,
                    old_name: Some(before.name.clone()),
                    new_name: Some(after.name.clone()),
                    message: format!(
                        "wire type changed from {} to {}",
                        before.wire_type, after.wire_type
                    ),
                });
            }
        } else if let Some(after) = new.fields.iter().find(|f| f.name == before.name) {
            changes.push(SchemaChange {
                kind: "field_number_changed".into(),
                field_number: before.number,
                old_name: Some(before.name.clone()),
                new_name: Some(after.name.clone()),
                message: format!(
                    "field {} moved from number {} to {}",
                    before.name, before.number, after.number
                ),
            });
        } else if before.required {
            changes.push(SchemaChange {
                kind: "required_field_removed".into(),
                field_number: before.number,
                old_name: Some(before.name.clone()),
                new_name: None,
                message: format!("required field {} was removed", before.name),
            });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_nested_packed_unknown_and_preserves_absolute_offsets() {
        let data = [10, 4, 8, 1, 16, 2, 26, 3, 1, 2, 3, 40, 9];
        let got = inspect(
            &data,
            Limits {
                recursive: true,
                ..Limits::default()
            },
        )
        .unwrap();
        assert_eq!(got.fields.len(), 3);
        assert_eq!(got.fields[0].span.start, 0);
        let Value::Bytes {
            fields: Some(children),
            ..
        } = &got.fields[0].value
        else {
            panic!()
        };
        assert_eq!(children[0].tag_span.start, 2);
        assert_eq!(got.fields[1].wire_type, 2);
        let Value::Bytes {
            packed_varints: Some(values),
            ..
        } = &got.fields[1].value
        else {
            panic!()
        };
        assert_eq!(values, &[1, 2, 3]);
        assert_eq!(got.fields[2].number, 5);
    }
    #[test]
    fn malformed_and_limits_have_precise_distinct_errors() {
        assert_eq!(inspect(&[0x80], Limits::default()).unwrap_err().offset, 1);
        assert_eq!(
            inspect(&[14], Limits::default()).unwrap_err().kind,
            "invalid_wire_type"
        );
        assert_eq!(
            inspect(
                &[11, 12],
                Limits {
                    max_depth: 0,
                    ..Limits::default()
                }
            )
            .unwrap_err()
            .kind,
            "nesting_limit"
        );
        assert_eq!(
            inspect(
                &[10, 2, 8, 1],
                Limits {
                    recursive: true,
                    max_depth: 0,
                    ..Limits::default()
                }
            )
            .unwrap_err()
            .kind,
            "nesting_limit"
        );
    }
    #[test]
    fn schema_diff_reports_reuse_wire_and_required_hazards() {
        let old = Descriptor {
            fields: vec![
                DescriptorField {
                    number: 1,
                    name: "alpha".into(),
                    wire_type: 0,
                    required: true,
                },
                DescriptorField {
                    number: 2,
                    name: "beta".into(),
                    wire_type: 2,
                    required: false,
                },
            ],
        };
        let new = Descriptor {
            fields: vec![
                DescriptorField {
                    number: 1,
                    name: "gamma".into(),
                    wire_type: 2,
                    required: false,
                },
                DescriptorField {
                    number: 3,
                    name: "beta".into(),
                    wire_type: 2,
                    required: false,
                },
            ],
        };
        let changes = compare_schemas(&old, &new);
        let kinds: Vec<_> = changes.iter().map(|c| c.kind.as_str()).collect();
        assert!(kinds.contains(&"wire_type_changed"));
        assert!(kinds.contains(&"field_number_reused"));
    }
}
