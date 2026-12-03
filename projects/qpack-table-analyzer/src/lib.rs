mod huffman;

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

const DEFAULT_MAX_CAPACITY: usize = 4096;
const DEFAULT_MAX_INSTRUCTIONS: usize = 100_000;
const DEFAULT_MAX_STREAM_BYTES: usize = 1_048_576;
// Name lengths for the 99 fields in the RFC 9204 static table.
const STATIC_NAME_LENGTHS: [usize; 99] = [
    10, 5, 3, 19, 14, 6, 4, 4, 17, 13, 13, 4, 8, 7, 10, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    6, 6, 15, 13, 28, 28, 27, 13, 13, 13, 13, 13, 13, 16, 16, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 5, 25, 25, 25, 4, 4, 22, 16, 7, 7, 7, 7, 7, 7, 7, 7, 7, 15, 32, 32, 28, 28, 28, 28, 29,
    30, 29, 29, 7, 13, 23, 10, 9, 9, 8, 6, 7, 6, 19, 25, 10, 15, 15, 15,
];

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
    DEFAULT_MAX_CAPACITY
}

fn default_limit() -> usize {
    DEFAULT_MAX_INSTRUCTIONS
}

fn default_stream_bytes() -> usize {
    DEFAULT_MAX_STREAM_BYTES
}

#[derive(Clone, Debug, Deserialize)]
pub struct Section {
    pub stream_id: u64,
    pub required_insert_count: u64,
    #[serde(default)]
    pub references: Vec<u64>,
    /// Encoder byte offset where this field section becomes available. Omitted sections arrive
    /// after the complete encoder stream, which preserves the original fixture format.
    #[serde(default)]
    pub encoder_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Transition {
    pub stream: String,
    pub offset: usize,
    pub operation: String,
    pub insert_count: u64,
    pub known_received_count: u64,
    pub capacity: usize,
    pub occupancy: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Diagnostic {
    pub stream: String,
    pub offset: usize,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required_insert_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_insert_count: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub insert_count: u64,
    pub known_received_count: u64,
    pub capacity: usize,
    pub occupancy: usize,
    pub entries: Vec<Entry>,
    pub blocked_streams: Vec<u64>,
    pub transitions: Vec<Transition>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Entry {
    /// One-based absolute insertion index, matching the section fixture format.
    pub absolute_index: u64,
    pub name_length: usize,
    pub value_length: usize,
    pub size: usize,
}

#[derive(Clone, Debug)]
struct Resident {
    index: u64,
    name_length: usize,
    value_length: usize,
    size: usize,
}

#[derive(Default)]
struct Table {
    entries: VecDeque<Resident>, // newest at the front, oldest at the back
    insert_count: u64,
    capacity: usize,
    occupancy: usize,
}

#[derive(Debug)]
struct ParseError {
    code: &'static str,
    message: String,
}

impl ParseError {
    fn malformed(message: impl Into<String>) -> Self {
        Self {
            code: "malformed_instruction",
            message: message.into(),
        }
    }

    fn truncated_string(message: impl Into<String>) -> Self {
        Self {
            code: "truncated_string",
            message: message.into(),
        }
    }
}

#[derive(Debug)]
enum EncoderInstruction {
    InsertWithNameReference {
        static_reference: bool,
        name_index: u64,
        value_length: usize,
    },
    InsertWithoutNameReference {
        name_length: usize,
        value_length: usize,
    },
    SetCapacity(u64),
    Duplicate(u64),
}

#[derive(Clone, Copy)]
struct LiteralString {
    decoded_length: usize,
    next: usize,
}

/// Decodes an RFC 9204 prefixed integer at `offset`, returning its value and encoded byte count.
pub fn decode_integer(bytes: &[u8], offset: usize, prefix: u8) -> Result<(u64, usize), String> {
    if !(1..=8).contains(&prefix) {
        return Err("prefix width must be 1..=8".into());
    }
    let first = *bytes.get(offset).ok_or("truncated prefixed integer")?;
    let mask = ((1u16 << prefix) - 1) as u8;
    let mut value = u64::from(first & mask);
    if value < u64::from(mask) {
        return Ok((value, 1));
    }

    let mut shift = 0u32;
    let mut position = offset
        .checked_add(1)
        .ok_or_else(|| "prefixed integer offset overflow".to_string())?;
    loop {
        let byte = *bytes.get(position).ok_or("truncated prefixed integer")?;
        let payload = u64::from(byte & 0x7f);
        if shift >= 64 || payload > (u64::MAX >> shift) {
            return Err("prefixed integer overflow".into());
        }
        value = value
            .checked_add(payload << shift)
            .ok_or_else(|| "prefixed integer overflow".to_string())?;
        position = position
            .checked_add(1)
            .ok_or_else(|| "prefixed integer offset overflow".to_string())?;
        if byte & 0x80 == 0 {
            return Ok((value, position - offset));
        }
        shift = shift
            .checked_add(7)
            .ok_or_else(|| "prefixed integer overflow".to_string())?;
        if shift >= 64 {
            return Err("prefixed integer overflow".into());
        }
    }
}

fn decode_string(bytes: &[u8], offset: usize, prefix: u8) -> Result<LiteralString, ParseError> {
    let first = *bytes
        .get(offset)
        .ok_or_else(|| ParseError::malformed("truncated string length"))?;
    let (encoded_length, prefix_bytes) =
        decode_integer(bytes, offset, prefix).map_err(ParseError::malformed)?;
    let encoded_length = usize::try_from(encoded_length)
        .map_err(|_| ParseError::truncated_string("string length exceeds platform bounds"))?;
    let start = offset
        .checked_add(prefix_bytes)
        .ok_or_else(|| ParseError::malformed("string offset overflow"))?;
    let end = start
        .checked_add(encoded_length)
        .ok_or_else(|| ParseError::truncated_string("string length overflows input bounds"))?;
    let payload = bytes
        .get(start..end)
        .ok_or_else(|| ParseError::truncated_string("string payload is truncated"))?;
    let huffman_flag = 1u8 << prefix;
    let decoded_length = if first & huffman_flag == 0 {
        encoded_length
    } else {
        huffman::decoded_len(payload).map_err(|message| ParseError {
            code: "invalid_huffman",
            message: message.into(),
        })?
    };
    Ok(LiteralString {
        decoded_length,
        next: end,
    })
}

fn parse_encoder_instruction(
    bytes: &[u8],
    start: usize,
) -> Result<(EncoderInstruction, usize, &'static str), ParseError> {
    let first = *bytes
        .get(start)
        .ok_or_else(|| ParseError::malformed("missing instruction byte"))?;
    if first & 0x80 != 0 {
        let (name_index, used) = decode_integer(bytes, start, 6).map_err(ParseError::malformed)?;
        let value_offset = start
            .checked_add(used)
            .ok_or_else(|| ParseError::malformed("instruction offset overflow"))?;
        let value = decode_string(bytes, value_offset, 7)?;
        Ok((
            EncoderInstruction::InsertWithNameReference {
                static_reference: first & 0x40 != 0,
                name_index,
                value_length: value.decoded_length,
            },
            value.next,
            "insert_with_name_reference",
        ))
    } else if first & 0x40 != 0 {
        let name = decode_string(bytes, start, 5)?;
        let value = decode_string(bytes, name.next, 7)?;
        Ok((
            EncoderInstruction::InsertWithoutNameReference {
                name_length: name.decoded_length,
                value_length: value.decoded_length,
            },
            value.next,
            "insert_without_name_reference",
        ))
    } else if first & 0x20 != 0 {
        let (capacity, used) = decode_integer(bytes, start, 5).map_err(ParseError::malformed)?;
        let next = start
            .checked_add(used)
            .ok_or_else(|| ParseError::malformed("instruction offset overflow"))?;
        Ok((
            EncoderInstruction::SetCapacity(capacity),
            next,
            "set_capacity",
        ))
    } else {
        let (relative_index, used) =
            decode_integer(bytes, start, 5).map_err(ParseError::malformed)?;
        let next = start
            .checked_add(used)
            .ok_or_else(|| ParseError::malformed("instruction offset overflow"))?;
        Ok((
            EncoderInstruction::Duplicate(relative_index),
            next,
            "duplicate",
        ))
    }
}

pub fn analyze(input: &Input) -> Report {
    let mut table = Table::default();
    let mut known_received_count = 0u64;
    let mut transitions = Vec::new();
    let mut diagnostics = Vec::new();
    let mut instruction_count = 0usize;
    let mut section_progress = SectionProgress::new(input, &mut diagnostics);

    if input.encoder.len() > input.max_stream_bytes || input.decoder.len() > input.max_stream_bytes
    {
        diagnostic(
            &mut diagnostics,
            "input",
            0,
            "stream_byte_limit",
            "encoder or decoder stream exceeds max_stream_bytes".into(),
        );
        section_progress.finish(input, table.insert_count, &mut diagnostics);
        return build_report(
            table,
            known_received_count,
            Vec::new(),
            transitions,
            diagnostics,
        );
    }

    decode_encoder(
        input,
        &mut table,
        &mut section_progress,
        &mut instruction_count,
        &mut transitions,
        &mut diagnostics,
    );
    section_progress.finish(input, table.insert_count, &mut diagnostics);

    let mut outstanding = section_progress.outstanding_sections(input);
    let cancelled_streams = decode_decoder(DecoderContext {
        bytes: &input.decoder,
        limit: input.max_instructions,
        instruction_count: &mut instruction_count,
        insert_count: table.insert_count,
        known_received_count: &mut known_received_count,
        outstanding: &mut outstanding,
        transitions: &mut transitions,
        diagnostics: &mut diagnostics,
        capacity: table.capacity,
        occupancy: table.occupancy,
    });
    let mut blocked_streams = section_progress.blocked_streams(input);
    blocked_streams.retain(|stream_id| !cancelled_streams.contains(stream_id));
    build_report(
        table,
        known_received_count,
        blocked_streams,
        transitions,
        diagnostics,
    )
}

fn build_report(
    table: Table,
    known_received_count: u64,
    blocked_streams: Vec<u64>,
    transitions: Vec<Transition>,
    diagnostics: Vec<Diagnostic>,
) -> Report {
    Report {
        insert_count: table.insert_count,
        known_received_count,
        capacity: table.capacity,
        occupancy: table.occupancy,
        entries: table
            .entries
            .into_iter()
            .map(|entry| Entry {
                absolute_index: entry.index,
                name_length: entry.name_length,
                value_length: entry.value_length,
                size: entry.size,
            })
            .collect(),
        blocked_streams,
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
        required_insert_count: None,
        current_insert_count: None,
    });
}

fn section_diagnostic(
    ds: &mut Vec<Diagnostic>,
    section: &Section,
    offset: usize,
    code: &str,
    message: String,
    current_insert_count: u64,
) {
    ds.push(Diagnostic {
        stream: "section".into(),
        offset,
        code: code.into(),
        message,
        stream_id: Some(section.stream_id),
        required_insert_count: Some(section.required_insert_count),
        current_insert_count: Some(current_insert_count),
    });
}

fn transition(
    ts: &mut Vec<Transition>,
    stream: &str,
    offset: usize,
    operation: &str,
    table: &Table,
    known_received_count: u64,
    stream_id: Option<u64>,
) {
    ts.push(Transition {
        stream: stream.into(),
        offset,
        operation: operation.into(),
        insert_count: table.insert_count,
        known_received_count,
        capacity: table.capacity,
        occupancy: table.occupancy,
        stream_id,
    });
}

fn decoder_transition(
    ts: &mut Vec<Transition>,
    offset: usize,
    operation: &str,
    insert_count: u64,
    known_received_count: u64,
    capacity: usize,
    occupancy: usize,
) {
    ts.push(Transition {
        stream: "decoder".into(),
        offset,
        operation: operation.into(),
        insert_count,
        known_received_count,
        capacity,
        occupancy,
        stream_id: None,
    });
}

fn decode_encoder(
    input: &Input,
    table: &mut Table,
    section_progress: &mut SectionProgress,
    instruction_count: &mut usize,
    ts: &mut Vec<Transition>,
    ds: &mut Vec<Diagnostic>,
) {
    let bytes = &input.encoder;
    let mut position = 0usize;
    section_progress.process_boundary(input, position, table, ds);

    while position < bytes.len() {
        if *instruction_count >= input.max_instructions {
            diagnostic(
                ds,
                "encoder",
                position,
                "instruction_limit",
                "instruction limit exceeded".into(),
            );
            break;
        }
        *instruction_count += 1;
        let start = position;
        let (instruction, next, operation) = match parse_encoder_instruction(bytes, start) {
            Ok(parsed) => parsed,
            Err(error) => {
                diagnostic(ds, "encoder", start, error.code, error.message);
                break;
            }
        };
        position = next;
        let inserted = apply_encoder_instruction(instruction, start, input.max_capacity, table, ds);
        transition(ts, "encoder", start, operation, table, 0, None);
        if inserted {
            section_progress.insertion_arrived(input, start, table, ts, ds);
        }
        section_progress.process_boundary(input, position, table, ds);
    }
}

fn apply_encoder_instruction(
    instruction: EncoderInstruction,
    offset: usize,
    max_capacity: usize,
    table: &mut Table,
    ds: &mut Vec<Diagnostic>,
) -> bool {
    match instruction {
        EncoderInstruction::SetCapacity(value) => {
            match usize::try_from(value) {
                Ok(value) if value <= max_capacity => {
                    table.capacity = value;
                    evict_until_fits(table, value);
                }
                Ok(value) => diagnostic(
                    ds,
                    "encoder",
                    offset,
                    "capacity_limit",
                    format!("capacity {value} exceeds configured maximum {max_capacity}"),
                ),
                Err(_) => diagnostic(
                    ds,
                    "encoder",
                    offset,
                    "capacity_limit",
                    "capacity exceeds platform bounds".into(),
                ),
            }
            false
        }
        EncoderInstruction::Duplicate(relative_index) => {
            let source = relative_target(table.insert_count, relative_index)
                .and_then(|index| table.entries.iter().find(|entry| entry.index == index))
                .cloned();
            match source {
                Some(source) => {
                    insert_entry(source.name_length, source.value_length, offset, table, ds)
                }
                None => {
                    diagnostic(
                        ds,
                        "encoder",
                        offset,
                        "invalid_reference",
                        format!("duplicate relative index {relative_index} is absent or evicted"),
                    );
                    false
                }
            }
        }
        EncoderInstruction::InsertWithNameReference {
            static_reference,
            name_index,
            value_length,
        } => {
            let name_length = if static_reference {
                usize::try_from(name_index)
                    .ok()
                    .and_then(|index| STATIC_NAME_LENGTHS.get(index).copied())
            } else {
                relative_target(table.insert_count, name_index)
                    .and_then(|index| table.entries.iter().find(|entry| entry.index == index))
                    .map(|entry| entry.name_length)
            };
            match name_length {
                Some(name_length) => insert_entry(name_length, value_length, offset, table, ds),
                None => {
                    let reference_kind = if static_reference {
                        "static"
                    } else {
                        "dynamic"
                    };
                    diagnostic(
                        ds,
                        "encoder",
                        offset,
                        "invalid_reference",
                        format!("{reference_kind} name reference {name_index} is absent or out of range"),
                    );
                    false
                }
            }
        }
        EncoderInstruction::InsertWithoutNameReference {
            name_length,
            value_length,
        } => insert_entry(name_length, value_length, offset, table, ds),
    }
}

fn relative_target(insert_count: u64, relative_index: u64) -> Option<u64> {
    insert_count.checked_sub(relative_index)
}

fn insert_entry(
    name_length: usize,
    value_length: usize,
    offset: usize,
    table: &mut Table,
    ds: &mut Vec<Diagnostic>,
) -> bool {
    let Some(size) = name_length
        .checked_add(value_length)
        .and_then(|length| length.checked_add(32))
    else {
        diagnostic(
            ds,
            "encoder",
            offset,
            "entry_size_overflow",
            "dynamic entry size overflows platform bounds".into(),
        );
        return false;
    };
    if size > table.capacity {
        diagnostic(
            ds,
            "encoder",
            offset,
            "entry_exceeds_capacity",
            format!(
                "entry size {size} exceeds current capacity {}",
                table.capacity
            ),
        );
        return false;
    }
    let Some(next_index) = table.insert_count.checked_add(1) else {
        diagnostic(
            ds,
            "encoder",
            offset,
            "integer_overflow",
            "insert count overflow".into(),
        );
        return false;
    };
    evict_for_insert(table, size);
    table.insert_count = next_index;
    table.occupancy += size;
    table.entries.push_front(Resident {
        index: next_index,
        name_length,
        value_length,
        size,
    });
    true
}

fn evict_for_insert(table: &mut Table, size: usize) {
    while table.occupancy > table.capacity - size {
        evict_oldest(table);
    }
}

fn evict_until_fits(table: &mut Table, capacity: usize) {
    while table.occupancy > capacity {
        evict_oldest(table);
    }
}

fn evict_oldest(table: &mut Table) {
    if let Some(entry) = table.entries.pop_back() {
        table.occupancy -= entry.size;
    }
}

struct SectionProgress {
    ordered_indices: Vec<usize>,
    next_index: usize,
    arrived: Vec<bool>,
    pending: Vec<usize>,
    section_limit: usize,
}

impl SectionProgress {
    fn new(input: &Input, ds: &mut Vec<Diagnostic>) -> Self {
        let section_limit = input.sections.len().min(input.max_instructions);
        if section_limit < input.sections.len() {
            diagnostic(
                ds,
                "section",
                0,
                "section_limit",
                format!(
                    "section count {} exceeds max_instructions {}",
                    input.sections.len(),
                    input.max_instructions
                ),
            );
        }
        let mut ordered_indices = (0..section_limit).collect::<Vec<_>>();
        ordered_indices.sort_by_key(|index| {
            input.sections[*index]
                .encoder_offset
                .unwrap_or(input.encoder.len())
        });
        Self {
            ordered_indices,
            next_index: 0,
            arrived: vec![false; section_limit],
            pending: Vec::new(),
            section_limit,
        }
    }

    fn section_offset(input: &Input, section_index: usize) -> usize {
        input.sections[section_index]
            .encoder_offset
            .unwrap_or(input.encoder.len())
    }

    fn process_boundary(
        &mut self,
        input: &Input,
        offset: usize,
        table: &Table,
        ds: &mut Vec<Diagnostic>,
    ) {
        while let Some(&section_index) = self.ordered_indices.get(self.next_index) {
            let section_offset = Self::section_offset(input, section_index);
            if section_offset > offset {
                break;
            }
            self.next_index += 1;
            if section_offset < offset {
                section_diagnostic(
                    ds,
                    &input.sections[section_index],
                    section_offset,
                    "invalid_section_offset",
                    "section offset falls inside an encoder instruction".into(),
                    table.insert_count,
                );
                continue;
            }
            self.arrived[section_index] = true;
            let section = &input.sections[section_index];
            if section.required_insert_count > table.insert_count {
                section_diagnostic(
                    ds,
                    section,
                    offset,
                    "blocked_stream",
                    format!(
                        "required insert count {} exceeds current count {}",
                        section.required_insert_count, table.insert_count
                    ),
                    table.insert_count,
                );
                self.pending.push(section_index);
            } else {
                validate_section_references(section, offset, table, ds);
            }
        }
    }

    fn insertion_arrived(
        &mut self,
        input: &Input,
        instruction_offset: usize,
        table: &Table,
        ts: &mut Vec<Transition>,
        ds: &mut Vec<Diagnostic>,
    ) {
        let mut still_pending = Vec::with_capacity(self.pending.len());
        for section_index in self.pending.drain(..) {
            let section = &input.sections[section_index];
            if section.required_insert_count <= table.insert_count {
                validate_section_references(section, instruction_offset, table, ds);
                transition(
                    ts,
                    "section",
                    instruction_offset,
                    "unblock_stream",
                    table,
                    0,
                    Some(section.stream_id),
                );
            } else {
                still_pending.push(section_index);
            }
        }
        self.pending = still_pending;
    }

    fn finish(&mut self, input: &Input, current_insert_count: u64, ds: &mut Vec<Diagnostic>) {
        while let Some(&section_index) = self.ordered_indices.get(self.next_index) {
            self.next_index += 1;
            let offset = Self::section_offset(input, section_index);
            let stream_len = input.encoder.len();
            section_diagnostic(
                ds,
                &input.sections[section_index],
                offset,
                if offset > stream_len {
                    "section_offset_out_of_range"
                } else {
                    "section_offset_unreached"
                },
                "section offset was not reached by the encoder stream parser".into(),
                current_insert_count,
            );
        }
    }

    fn blocked_streams(&self, input: &Input) -> Vec<u64> {
        let mut stream_ids = self
            .pending
            .iter()
            .map(|index| input.sections[*index].stream_id)
            .collect::<Vec<_>>();
        stream_ids.sort_unstable();
        stream_ids.dedup();
        stream_ids
    }

    fn outstanding_sections(&self, input: &Input) -> HashMap<u64, VecDeque<u64>> {
        let mut outstanding = HashMap::<u64, VecDeque<u64>>::new();
        for (index, section) in input.sections.iter().take(self.section_limit).enumerate() {
            if self.arrived[index] && section.required_insert_count > 0 {
                outstanding
                    .entry(section.stream_id)
                    .or_default()
                    .push_back(section.required_insert_count);
            }
        }
        outstanding
    }
}

fn validate_section_references(
    section: &Section,
    offset: usize,
    table: &Table,
    ds: &mut Vec<Diagnostic>,
) {
    for absolute_index in &section.references {
        if *absolute_index > section.required_insert_count
            || !table
                .entries
                .iter()
                .any(|entry| entry.index == *absolute_index)
        {
            let reason = if *absolute_index > section.required_insert_count {
                format!(
                    "absolute index {absolute_index} exceeds required insert count {}",
                    section.required_insert_count
                )
            } else {
                format!("absolute index {absolute_index} is absent or evicted")
            };
            section_diagnostic(
                ds,
                section,
                offset,
                "invalid_reference",
                reason,
                table.insert_count,
            );
        }
    }
}

struct DecoderContext<'a> {
    bytes: &'a [u8],
    limit: usize,
    instruction_count: &'a mut usize,
    insert_count: u64,
    known_received_count: &'a mut u64,
    outstanding: &'a mut HashMap<u64, VecDeque<u64>>,
    transitions: &'a mut Vec<Transition>,
    diagnostics: &'a mut Vec<Diagnostic>,
    capacity: usize,
    occupancy: usize,
}

fn decode_decoder(context: DecoderContext<'_>) -> HashSet<u64> {
    let DecoderContext {
        bytes,
        limit,
        instruction_count,
        insert_count,
        known_received_count,
        outstanding,
        transitions,
        diagnostics,
        capacity,
        occupancy,
    } = context;
    let mut position = 0usize;
    let mut cancelled_streams = HashSet::new();
    while position < bytes.len() {
        if *instruction_count >= limit {
            diagnostic(
                diagnostics,
                "decoder",
                position,
                "instruction_limit",
                "instruction limit exceeded".into(),
            );
            break;
        }
        *instruction_count += 1;
        let start = position;
        let first = bytes[position];
        let (operation, prefix) = if first & 0x80 != 0 {
            ("section_ack", 7)
        } else if first & 0x40 != 0 {
            ("stream_cancellation", 6)
        } else {
            ("insert_count_increment", 6)
        };
        let (value, used) = match decode_integer(bytes, position, prefix) {
            Ok(value) => value,
            Err(message) => {
                diagnostic(
                    diagnostics,
                    "decoder",
                    start,
                    "malformed_instruction",
                    message,
                );
                break;
            }
        };
        position += used;
        match operation {
            "section_ack" => {
                let section = outstanding.get(&value).and_then(VecDeque::front).copied();
                match section {
                    Some(required) if required <= insert_count => {
                        if let Some(queue) = outstanding.get_mut(&value) {
                            queue.pop_front();
                        }
                        *known_received_count = (*known_received_count).max(required);
                        if outstanding.get(&value).is_some_and(VecDeque::is_empty) {
                            outstanding.remove(&value);
                        }
                    }
                    Some(required) => diagnostic(
                        diagnostics,
                        "decoder",
                        start,
                        "invalid_section_ack",
                        format!("acknowledged section requires {required} inserts, only {insert_count} exist"),
                    ),
                    None => diagnostic(
                        diagnostics,
                        "decoder",
                        start,
                        "invalid_section_ack",
                        format!("stream {value} has no outstanding field section"),
                    ),
                }
            }
            "stream_cancellation" => {
                if outstanding.remove(&value).is_some() {
                    cancelled_streams.insert(value);
                } else {
                    diagnostic(
                        diagnostics,
                        "decoder",
                        start,
                        "invalid_stream_cancellation",
                        format!("stream {value} has no outstanding field section"),
                    );
                }
            }
            _ => {
                if value == 0
                    || known_received_count
                        .checked_add(value)
                        .is_none_or(|next| next > insert_count)
                {
                    diagnostic(
                        diagnostics,
                        "decoder",
                        start,
                        "invalid_insert_count_increment",
                        "increment is zero or advances known received count past insert count"
                            .into(),
                    );
                } else {
                    *known_received_count += value;
                }
            }
        }
        decoder_transition(
            transitions,
            start,
            operation,
            insert_count,
            *known_received_count,
            capacity,
            occupancy,
        );
    }
    cancelled_streams
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn huffman_decoder_measures_decoded_octets() {
        let encoded = [
            0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff,
        ];
        assert_eq!(huffman::decoded_len(&encoded).unwrap(), 15);
    }
}
