use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Debug, Deserialize)]
pub struct Input {
    #[serde(default = "default_capacity")]
    pub max_capacity: usize,
    #[serde(default = "default_limit")]
    pub max_instructions: usize,
    #[serde(default = "default_stream_bytes")]
    pub max_stream_bytes: usize,
    pub encoder: Vec<u8>,
    #[serde(default)]
    pub decoder: Vec<u8>,
    #[serde(default)]
    pub sections: Vec<Section>,
}
fn default_capacity() -> usize {
    4096
}
fn default_limit() -> usize {
    100_000
}
fn default_stream_bytes() -> usize {
    1_048_576
}

#[derive(Clone, Debug, Deserialize)]
pub struct Section {
    pub stream_id: u64,
    pub required_insert_count: u64,
    #[serde(default)]
    pub references: Vec<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transition {
    pub stream: String,
    pub offset: usize,
    pub operation: String,
    pub insert_count: u64,
    pub capacity: usize,
    pub occupancy: usize,
}
#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub stream: String,
    pub offset: usize,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<u64>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub insert_count: u64,
    pub capacity: usize,
    pub occupancy: usize,
    pub entries: Vec<Entry>,
    pub blocked_streams: Vec<u64>,
    pub transitions: Vec<Transition>,
    pub diagnostics: Vec<Diagnostic>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    pub absolute_index: u64,
    pub size: usize,
}
struct Resident {
    index: u64,
    size: usize,
}

pub fn decode_integer(bytes: &[u8], offset: usize, prefix: u8) -> Result<(u64, usize), String> {
    if !(1..=8).contains(&prefix) {
        return Err("prefix width must be 1..=8".into());
    }
    let first = *bytes.get(offset).ok_or("truncated prefixed integer")?;
    let mask = ((1u16 << prefix) - 1) as u8;
    let base = u64::from(first & mask);
    if base < u64::from(mask) {
        return Ok((base, 1));
    }
    let mut value = base;
    let mut shift = 0u32;
    let mut pos = offset + 1;
    loop {
        let byte = *bytes.get(pos).ok_or("truncated prefixed integer")?;
        let part = u64::from(byte & 0x7f)
            .checked_shl(shift)
            .ok_or("prefixed integer overflow")?;
        value = value.checked_add(part).ok_or("prefixed integer overflow")?;
        pos += 1;
        if byte & 0x80 == 0 {
            return Ok((value, pos - offset));
        }
        shift = shift.checked_add(7).ok_or("prefixed integer overflow")?;
        if shift >= 64 {
            return Err("prefixed integer overflow".into());
        }
    }
}

pub fn analyze(input: &Input) -> Report {
    let mut table = VecDeque::<Resident>::new();
    let (mut count, mut capacity, mut occupancy) = (0u64, 0usize, 0usize);
    let (mut transitions, mut diagnostics) = (Vec::new(), Vec::new());
    if input.encoder.len() > input.max_stream_bytes || input.decoder.len() > input.max_stream_bytes
    {
        diagnostic(
            &mut diagnostics,
            "input",
            0,
            "stream_byte_limit",
            "encoder or decoder stream exceeds max_stream_bytes".into(),
        );
        return Report {
            insert_count: count,
            capacity,
            occupancy,
            entries: Vec::new(),
            blocked_streams: Vec::new(),
            transitions,
            diagnostics,
        };
    }
    decode_encoder(
        input,
        &mut table,
        &mut count,
        &mut capacity,
        &mut occupancy,
        &mut transitions,
        &mut diagnostics,
    );
    let mut blocked = Vec::new();
    for section in &input.sections {
        let offset = input.encoder.len();
        if section.required_insert_count > count {
            blocked.push(section.stream_id);
            diagnostics.push(Diagnostic {
                stream: "section".into(),
                offset,
                code: "blocked_stream".into(),
                message: format!(
                    "required insert count {} exceeds current count {}",
                    section.required_insert_count, count
                ),
                stream_id: Some(section.stream_id),
            });
        }
        for index in &section.references {
            if !table.iter().any(|entry| entry.index == *index) {
                diagnostics.push(Diagnostic {
                    stream: "section".into(),
                    offset,
                    code: "invalid_reference".into(),
                    message: format!(
                        "absolute index {index} is absent, evicted, or not yet inserted"
                    ),
                    stream_id: Some(section.stream_id),
                });
            }
        }
    }
    decode_decoder(
        &input.decoder,
        input.max_instructions,
        count,
        &mut transitions,
        &mut diagnostics,
        capacity,
        occupancy,
    );
    Report {
        insert_count: count,
        capacity,
        occupancy,
        entries: table
            .iter()
            .map(|e| Entry {
                absolute_index: e.index,
                size: e.size,
            })
            .collect(),
        blocked_streams: blocked,
        transitions,
        diagnostics,
    }
}
fn diagnostic(ds: &mut Vec<Diagnostic>, stream: &str, offset: usize, code: &str, message: String) {
    ds.push(Diagnostic {
        stream: stream.into(),
        offset,
        code: code.into(),
        message,
        stream_id: None,
    })
}
fn decode_encoder(
    input: &Input,
    table: &mut VecDeque<Resident>,
    count: &mut u64,
    capacity: &mut usize,
    occupancy: &mut usize,
    ts: &mut Vec<Transition>,
    ds: &mut Vec<Diagnostic>,
) {
    let bytes = &input.encoder;
    let mut p = 0;
    let mut instructions = 0;
    while p < bytes.len() {
        if instructions >= input.max_instructions {
            diagnostic(
                ds,
                "encoder",
                p,
                "instruction_limit",
                "instruction limit exceeded".into(),
            );
            break;
        }
        instructions += 1;
        let start = p;
        let b = bytes[p];
        let (operation, prefix) = if b & 0x80 != 0 {
            ("insert_with_name_reference", 6)
        } else if b & 0x40 != 0 {
            ("insert_without_name_reference", 5)
        } else if b & 0x20 != 0 {
            ("set_capacity", 5)
        } else {
            ("duplicate", 5)
        };
        match decode_integer(bytes, p, prefix) {
            Err(e) => {
                diagnostic(ds, "encoder", start, "malformed_instruction", e);
                break;
            }
            Ok((value, n)) => {
                p += n;
                let mut insert = false;
                let mut size = 0usize;
                match operation {
                    "set_capacity" => {
                        let Ok(v) = usize::try_from(value) else {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "capacity_limit",
                                "capacity exceeds platform bounds".into(),
                            );
                            continue;
                        };
                        if v > input.max_capacity {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "capacity_limit",
                                format!(
                                    "capacity {v} exceeds configured maximum {}",
                                    input.max_capacity
                                ),
                            );
                            continue;
                        }
                        *capacity = v;
                        while *occupancy > *capacity {
                            if let Some(e) = table.pop_back() {
                                *occupancy -= e.size
                            }
                        }
                    }
                    "duplicate" => {
                        let target = count.checked_sub(value);
                        if let Some(src) = target
                            .and_then(|i| table.iter().find(|e| e.index == i))
                            .map(|e| e.size)
                        {
                            size = src;
                            insert = true
                        } else {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "invalid_reference",
                                format!("duplicate relative index {value} is absent or evicted"),
                            );
                        }
                    }
                    "insert_with_name_reference" | "insert_without_name_reference" => {
                        if operation == "insert_with_name_reference"
                            && bytes[start] & 0x40 == 0
                            && count
                                .checked_sub(value)
                                .is_none_or(|index| !table.iter().any(|entry| entry.index == index))
                        {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "invalid_reference",
                                format!("dynamic name reference {value} is absent or evicted"),
                            );
                            ts.push(Transition {
                                stream: "encoder".into(),
                                offset: start,
                                operation: operation.into(),
                                insert_count: *count,
                                capacity: *capacity,
                                occupancy: *occupancy,
                            });
                            continue;
                        }
                        if operation == "insert_without_name_reference" {
                            let Ok(name_len) = usize::try_from(value) else {
                                diagnostic(
                                    ds,
                                    "encoder",
                                    start,
                                    "string_limit",
                                    "name length exceeds platform bounds".into(),
                                );
                                break;
                            };
                            if name_len > bytes.len().saturating_sub(p) {
                                diagnostic(
                                    ds,
                                    "encoder",
                                    start,
                                    "truncated_string",
                                    "name string is truncated".into(),
                                );
                                break;
                            }
                            p += name_len;
                            size = name_len;
                        }
                        let (value_len, used) = match decode_integer(bytes, p, 7) {
                            Ok(v) => v,
                            Err(e) => {
                                diagnostic(ds, "encoder", start, "malformed_instruction", e);
                                break;
                            }
                        };
                        p += used;
                        let Ok(value_len) = usize::try_from(value_len) else {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "string_limit",
                                "value length exceeds platform bounds".into(),
                            );
                            break;
                        };
                        if value_len > bytes.len().saturating_sub(p) {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "truncated_string",
                                "value string is truncated".into(),
                            );
                            break;
                        }
                        p += value_len;
                        size = size.saturating_add(value_len).saturating_add(32);
                        insert = true;
                    }
                    _ => {}
                }
                if insert {
                    if size > *capacity {
                        diagnostic(
                            ds,
                            "encoder",
                            start,
                            "entry_exceeds_capacity",
                            "entry is larger than current capacity".into(),
                        )
                    } else {
                        while occupancy.saturating_add(size) > *capacity {
                            if let Some(e) = table.pop_back() {
                                *occupancy -= e.size
                            } else {
                                break;
                            }
                        }
                        if let Some(next) = count.checked_add(1) {
                            *count = next;
                            *occupancy += size;
                            table.push_front(Resident { index: next, size })
                        } else {
                            diagnostic(
                                ds,
                                "encoder",
                                start,
                                "integer_overflow",
                                "insert count overflow".into(),
                            )
                        }
                    }
                }
                ts.push(Transition {
                    stream: "encoder".into(),
                    offset: start,
                    operation: operation.into(),
                    insert_count: *count,
                    capacity: *capacity,
                    occupancy: *occupancy,
                });
            }
        }
    }
}
fn decode_decoder(
    bytes: &[u8],
    limit: usize,
    count: u64,
    ts: &mut Vec<Transition>,
    ds: &mut Vec<Diagnostic>,
    capacity: usize,
    occupancy: usize,
) {
    let mut p = 0;
    let mut n = 0;
    let mut acknowledged = 0u64;
    while p < bytes.len() {
        if n >= limit {
            diagnostic(
                ds,
                "decoder",
                p,
                "instruction_limit",
                "instruction limit exceeded".into(),
            );
            break;
        }
        n += 1;
        let start = p;
        let b = bytes[p];
        let (op, prefix) = if b & 0x80 != 0 {
            ("section_ack", 7)
        } else if b & 0x40 != 0 {
            ("stream_cancellation", 6)
        } else {
            ("insert_count_increment", 6)
        };
        match decode_integer(bytes, p, prefix) {
            Err(e) => {
                diagnostic(ds, "decoder", start, "malformed_instruction", e);
                break;
            }
            Ok((v, used)) => {
                p += used;
                if op == "insert_count_increment"
                    && (v == 0 || acknowledged.checked_add(v).is_none_or(|next| next > count))
                {
                    diagnostic(
                        ds,
                        "decoder",
                        start,
                        "invalid_insert_count_increment",
                        "increment is zero or overflows insert count".into(),
                    )
                } else if op == "insert_count_increment" {
                    acknowledged += v
                }
                ts.push(Transition {
                    stream: "decoder".into(),
                    offset: start,
                    operation: op.into(),
                    insert_count: count,
                    capacity,
                    occupancy,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn integer_boundaries_and_truncation() {
        assert_eq!(decode_integer(&[31, 0], 0, 5).unwrap(), (31, 2));
        assert_eq!(decode_integer(&[31, 1], 0, 5).unwrap(), (32, 2));
        assert!(decode_integer(&[31, 128], 0, 5).is_err());
    }
    #[test]
    fn capacity_eviction_and_reference_diagnostic() {
        let i = Input {
            max_capacity: 70,
            max_instructions: 20,
            max_stream_bytes: 1024,
            encoder: vec![0x3f, 39, 0x41, b'a', 0, 0x41, b'b', 0, 0x3f, 2],
            decoder: vec![],
            sections: vec![Section {
                stream_id: 7,
                required_insert_count: 3,
                references: vec![1],
            }],
        };
        let r = analyze(&i);
        assert_eq!(r.insert_count, 2);
        assert_eq!(r.entries.len(), 1);
        assert!(r.diagnostics.iter().any(|d| d.code == "invalid_reference"));
        assert!(r.blocked_streams.contains(&7));
    }
    #[test]
    fn truncated_instruction_is_reported() {
        let i = Input {
            max_capacity: 64,
            max_instructions: 10,
            max_stream_bytes: 1024,
            encoder: vec![0x45, b'a'],
            decoder: vec![],
            sections: vec![],
        };
        assert!(analyze(&i)
            .diagnostics
            .iter()
            .any(|d| d.code == "truncated_string"));
    }
}
