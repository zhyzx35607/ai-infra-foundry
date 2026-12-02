use serde::Serialize;
use std::io::{self, Read};

#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub length_bytes: usize,
    pub sequence_bytes: usize,
    pub checksum_bytes: usize,
    pub checksum: Checksum,
    pub byte_order: ByteOrder,
    pub max_record_bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub enum ByteOrder {
    BigEndian,
    LittleEndian,
}

#[derive(Debug, Clone, Copy)]
pub enum Checksum {
    Crc32,
    Fnv1a32,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            length_bytes: 4,
            sequence_bytes: 8,
            checksum_bytes: 4,
            checksum: Checksum::Crc32,
            byte_order: ByteOrder::BigEndian,
            max_record_bytes: 1 << 20,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_file_bytes: u64,
    pub max_records: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 1 << 30,
            max_records: 1_000_000,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Audit {
    pub classification: String,
    pub file_bytes: u64,
    pub valid_records: u64,
    pub first_sequence: Option<u64>,
    pub last_sequence: Option<u64>,
    pub valid_prefix_bytes: u64,
    pub truncation_offset: Option<u64>,
    pub damage_offset: Option<u64>,
    pub expected_sequence: Option<u64>,
    pub observed_sequence: Option<u64>,
    pub detail: String,
    pub repair_plan: RepairPlan,
}

#[derive(Debug, Serialize)]
pub struct RepairPlan {
    pub action: String,
    pub verified_truncation_offset: Option<u64>,
    pub preserved_records: u64,
    pub preserved_sequence_range: Option<(u64, u64)>,
    pub requires_operator_decision: bool,
    pub explanation: String,
}

#[derive(Debug)]
pub enum AuditError {
    Io(io::Error),
    InvalidFormat(String),
    LimitExceeded(&'static str),
}
impl std::fmt::Display for AuditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::InvalidFormat(s) => write!(f, "invalid format: {s}"),
            Self::LimitExceeded(s) => write!(f, "limit exceeded: {s}"),
        }
    }
}
impl std::error::Error for AuditError {}
impl From<io::Error> for AuditError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn read_exact_count<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        match reader.read(&mut buf[got..])? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}
fn decode(bytes: &[u8], order: ByteOrder) -> u64 {
    match order {
        ByteOrder::BigEndian => bytes.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b)),
        ByteOrder::LittleEndian => bytes
            .iter()
            .rev()
            .fold(0u64, |n, b| (n << 8) | u64::from(*b)),
    }
}
fn checksum(kind: Checksum, bytes: &[u8]) -> u32 {
    match kind {
        Checksum::Fnv1a32 => bytes.iter().fold(0x811c9dc5u32, |h, b| {
            (h ^ u32::from(*b)).wrapping_mul(0x01000193)
        }),
        Checksum::Crc32 => {
            let mut crc = !0u32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
                }
            }
            !crc
        }
    }
}
struct Finding<'a> {
    classification: &'a str,
    file_bytes: u64,
    count: u64,
    first: Option<u64>,
    last: Option<u64>,
    valid: u64,
    offset: Option<u64>,
    damage: Option<u64>,
    expected: Option<u64>,
    observed: Option<u64>,
    detail: String,
    decision: bool,
}
fn result(finding: Finding<'_>) -> Audit {
    let Finding {
        classification,
        file_bytes,
        count,
        first,
        last,
        valid,
        offset,
        damage,
        expected,
        observed,
        detail,
        decision,
    } = finding;
    let truncatable = matches!(classification, "torn_final_header" | "torn_final_payload");
    let action = if classification == "clean_eof" {
        "none"
    } else if truncatable {
        "truncate_verified_tail"
    } else {
        "preserve_and_require_review"
    };
    let explanation = if truncatable {
        "Only an incomplete final record follows the verified prefix; truncation to its start is explicit and non-mutating."
    } else if classification == "clean_eof" {
        "The log ends exactly after a verified record."
    } else {
        "No automatic truncation is authorized because corruption or sequence discontinuity makes the remaining bytes uncertain."
    };
    Audit {
        classification: classification.into(),
        file_bytes,
        valid_records: count,
        first_sequence: first,
        last_sequence: last,
        valid_prefix_bytes: valid,
        truncation_offset: if truncatable { offset } else { None },
        damage_offset: damage,
        expected_sequence: expected,
        observed_sequence: observed,
        detail,
        repair_plan: RepairPlan {
            action: action.into(),
            verified_truncation_offset: if truncatable { offset } else { None },
            preserved_records: count,
            preserved_sequence_range: first.zip(last),
            requires_operator_decision: decision,
            explanation: explanation.into(),
        },
    }
}

pub fn audit<R: Read>(mut reader: R, format: Format, limits: Limits) -> Result<Audit, AuditError> {
    if !(1..=8).contains(&format.length_bytes)
        || !(1..=8).contains(&format.sequence_bytes)
        || format.checksum_bytes != 4
        || format.max_record_bytes == 0
    {
        return Err(AuditError::InvalidFormat("length and sequence widths must be 1..=8, checksum width must be 4, and max record size must be positive".into()));
    }
    let header_size = format.length_bytes + format.sequence_bytes;
    let mut offset = 0u64;
    let mut count = 0u64;
    let mut first = None;
    let mut last = None;
    loop {
        if offset >= limits.max_file_bytes {
            return Err(AuditError::LimitExceeded("max_file_bytes"));
        }
        if count >= limits.max_records {
            return Err(AuditError::LimitExceeded("max_records"));
        }
        let mut header = vec![0; header_size];
        let got = read_exact_count(&mut reader, &mut header)?;
        let file_bytes = offset + got as u64;
        if got == 0 {
            return Ok(result(Finding {
                classification: "clean_eof",
                file_bytes,
                count,
                first,
                last,
                valid: offset,
                offset: None,
                damage: None,
                expected: None,
                observed: None,
                detail: "clean end of log".into(),
                decision: false,
            }));
        }
        if got < header_size {
            return Ok(result(Finding {
                classification: "torn_final_header",
                file_bytes,
                count,
                first,
                last,
                valid: offset,
                offset: Some(offset),
                damage: None,
                expected: None,
                observed: None,
                detail: format!("received {got} of {header_size} header bytes"),
                decision: false,
            }));
        }
        let length = decode(&header[..format.length_bytes], format.byte_order);
        let sequence = decode(&header[format.length_bytes..], format.byte_order);
        let body_len = usize::try_from(length)
            .map_err(|_| AuditError::InvalidFormat("record length does not fit platform".into()))?;
        if body_len > format.max_record_bytes {
            return Ok(result(Finding {
                classification: "oversized_record",
                file_bytes,
                count,
                first,
                last,
                valid: offset,
                offset: None,
                damage: Some(offset),
                expected: None,
                observed: None,
                detail: format!(
                    "record length {body_len} exceeds limit {}",
                    format.max_record_bytes
                ),
                decision: true,
            }));
        }
        let expected_len = header_size
            .checked_add(body_len)
            .and_then(|v| v.checked_add(format.checksum_bytes))
            .ok_or_else(|| AuditError::InvalidFormat("record size overflow".into()))?;
        if expected_len as u64 > limits.max_file_bytes.saturating_sub(offset) {
            return Err(AuditError::LimitExceeded("max_file_bytes"));
        }
        let mut rest = vec![0u8; body_len + format.checksum_bytes];
        let read = read_exact_count(&mut reader, &mut rest)?;
        let file_bytes = offset + header_size as u64 + read as u64;
        if read < body_len + format.checksum_bytes {
            return Ok(result(Finding {
                classification: "torn_final_payload",
                file_bytes,
                count,
                first,
                last,
                valid: offset,
                offset: Some(offset),
                damage: None,
                expected: None,
                observed: None,
                detail: format!(
                    "received {read} of {} payload and checksum bytes",
                    body_len + format.checksum_bytes
                ),
                decision: false,
            }));
        }
        let stored = decode(&rest[body_len..], format.byte_order) as u32;
        let mut material = header.clone();
        material.extend_from_slice(&rest[..body_len]);
        if checksum(format.checksum, &material) != stored {
            return Ok(result(Finding {
                classification: "checksum_corruption",
                file_bytes,
                count,
                first,
                last,
                valid: offset,
                offset: None,
                damage: Some(offset),
                expected: None,
                observed: Some(sequence),
                detail: "record checksum mismatch; later records are not trusted".into(),
                decision: true,
            }));
        }
        let expected = last.map(|v: u64| v.saturating_add(1));
        if let Some(wanted) = expected {
            if sequence != wanted {
                return Ok(result(Finding {
                    classification: "sequence_gap",
                    file_bytes,
                    count,
                    first,
                    last,
                    valid: offset,
                    offset: None,
                    damage: Some(offset),
                    expected: Some(wanted),
                    observed: Some(sequence),
                    detail: "record sequence is discontinuous".into(),
                    decision: true,
                }));
            }
        }
        first.get_or_insert(sequence);
        last = Some(sequence);
        count += 1;
        offset += expected_len as u64;
    }
}

pub fn encode_record(sequence: u64, payload: &[u8], format: Format) -> Result<Vec<u8>, AuditError> {
    if payload.len() > format.max_record_bytes
        || format.length_bytes > 8
        || format.sequence_bytes > 8
        || format.checksum_bytes != 4
    {
        return Err(AuditError::InvalidFormat(
            "record does not fit configured format".into(),
        ));
    }
    let mut bytes =
        Vec::with_capacity(format.length_bytes + format.sequence_bytes + payload.len() + 4);
    fn append_num(out: &mut Vec<u8>, value: u64, width: usize, order: ByteOrder) {
        for index in 0..width {
            let shift = match order {
                ByteOrder::BigEndian => (width - 1 - index) * 8,
                ByteOrder::LittleEndian => index * 8,
            };
            out.push((value >> shift) as u8);
        }
    }
    append_num(
        &mut bytes,
        payload.len() as u64,
        format.length_bytes,
        format.byte_order,
    );
    append_num(
        &mut bytes,
        sequence,
        format.sequence_bytes,
        format.byte_order,
    );
    bytes.extend_from_slice(payload);
    let sum = checksum(format.checksum, &bytes);
    append_num(&mut bytes, u64::from(sum), 4, format.byte_order);
    Ok(bytes)
}
