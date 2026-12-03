//! Bounded wire-level validation for binary `FileDescriptorSet` inputs.
//!
//! This pass descends through descriptor records needed for compatibility analysis
//! and declaration budgeting. Other length-delimited values (names, options and source
//! information) remain opaque; their enclosing protobuf wire framing is still checked.

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_WIRE_FIELDS: usize = 1_000_000;
const MAX_DECLARATIONS: usize = 200_000;
const MAX_DEPTH: usize = 128;
const MAX_FIELD_NUMBER: u64 = (1 << 29) - 1;

#[derive(Clone, Copy)]
struct Limits {
    input_bytes: usize,
    wire_fields: usize,
    declarations: usize,
    depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes: MAX_INPUT_BYTES,
            wire_fields: MAX_WIRE_FIELDS,
            declarations: MAX_DECLARATIONS,
            depth: MAX_DEPTH,
        }
    }
}

#[derive(Default)]
struct Budget {
    wire_fields: usize,
    declarations: usize,
}

#[derive(Debug, Clone, Copy)]
enum Record {
    FileDescriptorSet,
    FileDescriptorProto,
    DescriptorProto,
    FieldDescriptorProto,
    OneofDescriptorProto,
    ReservedRange,
    EnumDescriptorProto,
    EnumValueDescriptorProto,
    EnumReservedRange,
    ServiceDescriptorProto,
    MethodDescriptorProto,
    ExtensionRange,
}

/// Check the binary wire framing and bound descriptor declarations before decoding.
///
/// The normal descriptor decoder can then convert the validated bytes into its typed
/// representation without accepting an unbounded declaration tree or malformed framing.
pub fn validate_binary_descriptor(input: &[u8]) -> Result<(), String> {
    validate_with_limits(input, Limits::default())
}

fn validate_with_limits(input: &[u8], limits: Limits) -> Result<(), String> {
    if input.len() > limits.input_bytes {
        return Err(format!(
            "resource limit: descriptor input exceeds {} bytes",
            limits.input_bytes
        ));
    }
    let mut budget = Budget::default();
    parse_record(input, Record::FileDescriptorSet, 0, 0, limits, &mut budget)
}

fn parse_record(
    bytes: &[u8],
    record: Record,
    depth: usize,
    base_offset: usize,
    limits: Limits,
    budget: &mut Budget,
) -> Result<(), String> {
    if depth > limits.depth {
        return Err(format!(
            "resource limit: descriptor nesting exceeds {} at byte {base_offset}",
            limits.depth
        ));
    }
    if !matches!(record, Record::FileDescriptorSet) {
        budget.declarations = budget
            .declarations
            .checked_add(1)
            .ok_or_else(|| "resource limit: descriptor declaration counter overflow".to_owned())?;
        if budget.declarations > limits.declarations {
            return Err(format!(
                "resource limit: descriptor declarations exceed {} at byte {base_offset}",
                limits.declarations
            ));
        }
    }

    let mut pos = 0;
    while pos < bytes.len() {
        let field_offset = base_offset + pos;
        let key = read_varint(bytes, &mut pos, base_offset)?;
        let number = key >> 3;
        let wire = (key & 7) as u8;
        if !valid_field_number(number) {
            return Err(format!(
                "malformed descriptor: invalid field number {number} at byte {field_offset}"
            ));
        }
        budget.wire_fields = budget
            .wire_fields
            .checked_add(1)
            .ok_or_else(|| "resource limit: wire field counter overflow".to_owned())?;
        if budget.wire_fields > limits.wire_fields {
            return Err(format!(
                "resource limit: descriptor wire fields exceed {} at byte {field_offset}",
                limits.wire_fields
            ));
        }

        let payload = match wire {
            0 => {
                read_varint(bytes, &mut pos, base_offset)?;
                None
            }
            1 => {
                consume_fixed(bytes, &mut pos, 8, base_offset)?;
                None
            }
            2 => {
                let length_offset = pos;
                let length = read_varint(bytes, &mut pos, base_offset)?;
                let length = usize::try_from(length).map_err(|_| {
                    format!(
                        "malformed descriptor: length overflow at byte {}",
                        base_offset + length_offset
                    )
                })?;
                let end = pos.checked_add(length).ok_or_else(|| {
                    format!(
                        "malformed descriptor: length overflow at byte {}",
                        base_offset + length_offset
                    )
                })?;
                if end > bytes.len() {
                    return Err(format!(
                        "malformed descriptor: declared {length} bytes, only {} remain at byte {}",
                        bytes.len() - pos,
                        base_offset + length_offset
                    ));
                }
                let payload_start = pos;
                let payload = &bytes[payload_start..end];
                pos = end;
                Some((payload, base_offset + payload_start))
            }
            3 => {
                consume_group(bytes, &mut pos, number, 1, base_offset, limits, budget)?;
                // Groups are legal protobuf unknown fields but never descriptor records.
                None
            }
            4 => {
                return Err(format!(
                    "malformed descriptor: unexpected end-group at byte {field_offset}"
                ));
            }
            5 => {
                consume_fixed(bytes, &mut pos, 4, base_offset)?;
                None
            }
            _ => {
                return Err(format!(
                    "malformed descriptor: reserved wire type {wire} at byte {field_offset}"
                ));
            }
        };

        if let Some(expected) = expected_wire(record, number as u32) {
            let wire_matches =
                if matches!(record, Record::FileDescriptorProto) && matches!(number, 10 | 11) {
                    matches!(wire, 0 | 2)
                } else {
                    wire == expected
                };
            if !wire_matches {
                return Err(format!(
                    "malformed descriptor: field {number} in {record:?} has wire type {wire}, expected {expected} at byte {field_offset}"
                ));
            }
        }

        let nested = nested_record(record, number as u32);
        if let (Some(child), Some((payload, payload_offset))) = (nested, payload) {
            parse_record(payload, child, depth + 1, payload_offset, limits, budget)?;
        }
    }
    Ok(())
}

fn expected_wire(record: Record, number: u32) -> Option<u8> {
    match record {
        Record::FileDescriptorSet => (number == 1).then_some(2),
        Record::FileDescriptorProto => match number {
            1..=9 => Some(2),
            10 | 11 => Some(0), // Also permits packed wire type 2 below.
            12 => Some(2),
            14 => Some(0),
            _ => None,
        },
        Record::DescriptorProto => match number {
            1..=10 => Some(2),
            _ => None,
        },
        Record::FieldDescriptorProto => match number {
            1 | 2 | 6 | 7 | 8 | 10 => Some(2),
            3 | 4 | 5 | 9 | 17 => Some(0),
            _ => None,
        },
        Record::OneofDescriptorProto => match number {
            1 | 2 => Some(2),
            _ => None,
        },
        Record::ReservedRange => match number {
            1 | 2 => Some(0),
            _ => None,
        },
        Record::EnumDescriptorProto => match number {
            1..=5 => Some(2),
            _ => None,
        },
        Record::EnumValueDescriptorProto => match number {
            1 | 3 => Some(2),
            2 => Some(0),
            _ => None,
        },
        Record::EnumReservedRange => match number {
            1 | 2 => Some(0),
            _ => None,
        },
        Record::ServiceDescriptorProto => match number {
            1..=3 => Some(2),
            _ => None,
        },
        Record::MethodDescriptorProto => match number {
            1..=4 => Some(2),
            5 | 6 => Some(0),
            _ => None,
        },
        Record::ExtensionRange => match number {
            1 | 2 => Some(0),
            3 => Some(2),
            _ => None,
        },
    }
}

fn nested_record(record: Record, number: u32) -> Option<Record> {
    match (record, number) {
        (Record::FileDescriptorSet, 1) => Some(Record::FileDescriptorProto),
        (Record::FileDescriptorProto, 4) => Some(Record::DescriptorProto),
        (Record::FileDescriptorProto, 5) => Some(Record::EnumDescriptorProto),
        (Record::FileDescriptorProto, 6) => Some(Record::ServiceDescriptorProto),
        (Record::FileDescriptorProto, 7) => Some(Record::FieldDescriptorProto),
        (Record::DescriptorProto, 2 | 6) => Some(Record::FieldDescriptorProto),
        (Record::DescriptorProto, 3) => Some(Record::DescriptorProto),
        (Record::DescriptorProto, 4) => Some(Record::EnumDescriptorProto),
        (Record::DescriptorProto, 5) => Some(Record::ExtensionRange),
        (Record::DescriptorProto, 8) => Some(Record::OneofDescriptorProto),
        (Record::DescriptorProto, 9) => Some(Record::ReservedRange),
        (Record::EnumDescriptorProto, 2) => Some(Record::EnumValueDescriptorProto),
        (Record::EnumDescriptorProto, 4) => Some(Record::EnumReservedRange),
        (Record::ServiceDescriptorProto, 2) => Some(Record::MethodDescriptorProto),
        _ => None,
    }
}

fn valid_field_number(number: u64) -> bool {
    number != 0 && number <= MAX_FIELD_NUMBER && !(19_000..=19_999).contains(&number)
}

fn read_varint(bytes: &[u8], pos: &mut usize, base_offset: usize) -> Result<u64, String> {
    let start = *pos;
    let mut value = 0u64;
    for index in 0..10 {
        let Some(byte) = bytes.get(*pos).copied() else {
            return Err(format!(
                "malformed descriptor: truncated varint at byte {}",
                base_offset + *pos
            ));
        };
        *pos += 1;
        if index == 9 && byte > 1 {
            return Err(format!(
                "malformed descriptor: varint overflow at byte {}",
                base_offset + start
            ));
        }
        value |= u64::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(format!(
        "malformed descriptor: varint exceeds ten bytes at byte {}",
        base_offset + start
    ))
}

fn consume_fixed(
    bytes: &[u8],
    pos: &mut usize,
    size: usize,
    base_offset: usize,
) -> Result<(), String> {
    let end = pos.checked_add(size).ok_or_else(|| {
        format!(
            "malformed descriptor: fixed-width offset overflow at byte {}",
            base_offset + *pos
        )
    })?;
    if end > bytes.len() {
        return Err(format!(
            "malformed descriptor: truncated fixed-width value at byte {}",
            base_offset + *pos
        ));
    }
    *pos = end;
    Ok(())
}

fn consume_group(
    bytes: &[u8],
    pos: &mut usize,
    expected: u64,
    depth: usize,
    base_offset: usize,
    limits: Limits,
    budget: &mut Budget,
) -> Result<(), String> {
    if depth > limits.depth {
        return Err(format!(
            "resource limit: descriptor group nesting exceeds {} at byte {}",
            limits.depth,
            base_offset + *pos
        ));
    }
    loop {
        if *pos == bytes.len() {
            return Err(format!(
                "malformed descriptor: unterminated group at byte {}",
                base_offset + *pos
            ));
        }
        let offset = *pos;
        let key = read_varint(bytes, pos, base_offset)?;
        let number = key >> 3;
        let wire = (key & 7) as u8;
        if !valid_field_number(number) {
            return Err(format!(
                "malformed descriptor: invalid group field number {number} at byte {}",
                base_offset + offset
            ));
        }
        if wire == 4 {
            if number == expected {
                return Ok(());
            }
            return Err(format!(
                "malformed descriptor: mismatched end-group field {number} at byte {}",
                base_offset + offset
            ));
        }
        budget.wire_fields = budget
            .wire_fields
            .checked_add(1)
            .ok_or_else(|| "resource limit: wire field counter overflow".to_owned())?;
        if budget.wire_fields > limits.wire_fields {
            return Err(format!(
                "resource limit: descriptor wire fields exceed {} at byte {}",
                limits.wire_fields,
                base_offset + offset
            ));
        }
        match wire {
            0 => {
                read_varint(bytes, pos, base_offset)?;
            }
            1 => consume_fixed(bytes, pos, 8, base_offset)?,
            2 => {
                let length_offset = *pos;
                let length =
                    usize::try_from(read_varint(bytes, pos, base_offset)?).map_err(|_| {
                        format!(
                            "malformed descriptor: group length overflow at byte {}",
                            base_offset + length_offset
                        )
                    })?;
                let end = pos.checked_add(length).ok_or_else(|| {
                    format!(
                        "malformed descriptor: group length overflow at byte {}",
                        base_offset + length_offset
                    )
                })?;
                if end > bytes.len() {
                    return Err(format!(
                        "malformed descriptor: truncated group payload at byte {}",
                        base_offset + length_offset
                    ));
                }
                *pos = end;
            }
            3 => consume_group(bytes, pos, number, depth + 1, base_offset, limits, budget)?,
            5 => consume_fixed(bytes, pos, 4, base_offset)?,
            _ => {
                return Err(format!(
                    "malformed descriptor: reserved group wire type {wire} at byte {}",
                    base_offset + offset
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{validate_binary_descriptor, validate_with_limits, Limits};

    fn bytes_field(number: u8, payload: &[u8]) -> Vec<u8> {
        let mut result = vec![number << 3 | 2, payload.len() as u8];
        result.extend_from_slice(payload);
        result
    }

    fn varint_field(number: u8, value: u8) -> Vec<u8> {
        vec![number << 3, value]
    }

    #[test]
    fn accepts_descriptor_message_metadata_records() {
        // File -> message -> field + oneof + reserved range.
        let field = [
            bytes_field(1, b"id"),
            varint_field(3, 1),
            varint_field(4, 1),
            varint_field(5, 5),
            varint_field(9, 0),
        ]
        .concat();
        let oneof = bytes_field(1, b"choice");
        let range = [varint_field(1, 2), varint_field(2, 4)].concat();
        let message = [
            bytes_field(1, b"Sample"),
            bytes_field(2, &field),
            bytes_field(8, &oneof),
            bytes_field(9, &range),
        ]
        .concat();
        let file = bytes_field(4, &message);
        let descriptor_set = bytes_field(1, &file);
        validate_binary_descriptor(&descriptor_set).unwrap();
    }

    #[test]
    fn rejects_truncation_bad_wire_types_and_depth_overflow() {
        assert!(validate_binary_descriptor(&[0x0a, 0x02, 0x01]).is_err());
        // FileDescriptorSet.file must be length-delimited.
        assert!(validate_binary_descriptor(&[0x08, 0x01]).is_err());

        let mut nested = Vec::new();
        for _ in 0..4 {
            nested = bytes_field(3, &nested);
        }
        nested = bytes_field(4, &nested);
        nested = bytes_field(1, &nested);
        let limited = Limits {
            depth: 3,
            ..Limits::default()
        };
        assert!(validate_with_limits(&nested, limited).is_err());
    }

    #[test]
    fn bounds_wire_fields_and_descriptor_declarations() {
        let descriptor = [0x0a, 0x00, 0x0a, 0x00];
        let limits = Limits {
            wire_fields: 1,
            ..Limits::default()
        };
        assert!(validate_with_limits(&descriptor, limits).is_err());

        // Two FileDescriptorProto records under one set.
        let descriptor = [0x0a, 0x00, 0x0a, 0x00];
        let limits = Limits {
            declarations: 1,
            ..Limits::default()
        };
        assert!(validate_with_limits(&descriptor, limits).is_err());
    }

    #[test]
    fn accepts_packed_file_dependencies_and_counts_other_declarations() {
        // public_dependency accepts unpacked varints; weak_dependency accepts packed varints.
        let file = [0x50, 0x01, 0x5a, 0x01, 0x01];
        validate_binary_descriptor(&bytes_field(1, &file)).unwrap();

        let enum_value = [bytes_field(1, b"A"), varint_field(2, 0)].concat();
        let enum_decl = [bytes_field(1, b"E"), bytes_field(2, &enum_value)].concat();
        let method = [
            bytes_field(1, b"Call"),
            bytes_field(2, b".Input"),
            bytes_field(3, b".Output"),
        ]
        .concat();
        let service = [bytes_field(1, b"Api"), bytes_field(2, &method)].concat();
        let extension = [
            bytes_field(1, b"extra"),
            varint_field(3, 100),
            varint_field(4, 1),
            varint_field(5, 5),
        ]
        .concat();
        let file = [
            bytes_field(5, &enum_decl),
            bytes_field(6, &service),
            bytes_field(7, &extension),
        ]
        .concat();
        let descriptor = bytes_field(1, &file);
        let limits = Limits {
            declarations: 5,
            ..Limits::default()
        };
        assert!(validate_with_limits(&descriptor, limits).is_err());
        validate_binary_descriptor(&descriptor).unwrap();
    }
}
