//! Bounded WAL framing, validation, and deterministic key-value replay.
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::{self, Read};

const MAGIC: &[u8; 4] = b"WALR";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Put(Vec<u8>, Vec<u8>),
    Delete(Vec<u8>),
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_records: u64,
    pub max_payload_bytes: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 256 * 1024 * 1024,
            max_records: 1_000_000,
            max_payload_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TailReason {
    CleanEof,
    TruncatedHeader,
    TruncatedPayload,
    BadMagic,
    UnsupportedVersion,
    InvalidKind,
    PayloadTooLarge,
    ChecksumMismatch,
    SequenceGap,
    InvalidTransaction,
    UncommittedTransaction,
    ByteLimit,
    RecordLimit,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecoveryReport {
    pub valid_prefix_bytes: u64,
    pub input_bytes: u64,
    pub valid_records: u64,
    pub committed_transactions: u64,
    pub discarded_tail_reason: TailReason,
    pub state: Vec<KeyValue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct KeyValue {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Debug)]
pub enum RecoveryError {
    Io(io::Error),
    LimitExceeded { kind: &'static str, limit: u64 },
}
impl std::fmt::Display for RecoveryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::LimitExceeded { kind, limit } => {
                write!(f, "{kind} exceeds configured limit {limit}")
            }
        }
    }
}
impl std::error::Error for RecoveryError {}
impl From<io::Error> for RecoveryError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Record layout: magic[4], version[1], kind[1], reserved[2], sequence[8],
/// payload length[4], CRC-32[4], payload. Kind 1 is an operation, kind 2 commits.
pub fn encode_record(sequence: u64, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(kind);
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&sequence.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    let checksum = crc32(&out[4..20], payload);
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn encode_transaction(first_sequence: u64, operations: &[Operation]) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let payload = encode_operation(operation);
        out.extend(encode_record(first_sequence + index as u64, 1, &payload));
    }
    out.extend(encode_record(
        first_sequence + operations.len() as u64,
        2,
        &[],
    ));
    out
}

fn encode_operation(operation: &Operation) -> Vec<u8> {
    let mut out = Vec::new();
    match operation {
        Operation::Put(key, value) => {
            out.push(1);
            out.extend_from_slice(&(key.len() as u32).to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(value);
        }
        Operation::Delete(key) => {
            out.push(2);
            out.extend_from_slice(&(key.len() as u32).to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(key);
        }
    }
    out
}

/// Scans sequentially and exposes state only at complete, validated commit markers.
pub fn recover<R: Read>(mut reader: R, limits: Limits) -> Result<RecoveryReport, RecoveryError> {
    let mut offset = 0u64;
    let mut expected_sequence = 1u64;
    let mut records = 0u64;
    let mut committed = 0u64;
    let mut committed_boundary = 0u64;
    let mut state = BTreeMap::new();
    let mut pending = Vec::<Operation>::new();
    let mut reason = TailReason::CleanEof;
    loop {
        if offset >= limits.max_bytes {
            reason = TailReason::ByteLimit;
            break;
        }
        let mut header = [0u8; HEADER_LEN];
        let count = read_some(&mut reader, &mut header)?;
        if count == 0 {
            break;
        }
        offset += count as u64;
        if count != HEADER_LEN {
            reason = TailReason::TruncatedHeader;
            break;
        }
        if records >= limits.max_records {
            reason = TailReason::RecordLimit;
            break;
        }
        if &header[..4] != MAGIC {
            reason = TailReason::BadMagic;
            break;
        }
        if header[4] != VERSION {
            reason = TailReason::UnsupportedVersion;
            break;
        }
        let kind = header[5];
        if kind != 1 && kind != 2 {
            reason = TailReason::InvalidKind;
            break;
        }
        let sequence = u64::from_le_bytes(header[8..16].try_into().unwrap());
        if sequence != expected_sequence {
            reason = TailReason::SequenceGap;
            break;
        }
        let payload_len = u32::from_le_bytes(header[16..20].try_into().unwrap());
        if payload_len > limits.max_payload_bytes {
            reason = TailReason::PayloadTooLarge;
            break;
        }
        let end = offset
            .checked_add(payload_len as u64)
            .ok_or(RecoveryError::LimitExceeded {
                kind: "input bytes",
                limit: limits.max_bytes,
            })?;
        if end > limits.max_bytes {
            reason = TailReason::ByteLimit;
            break;
        }
        let mut payload = vec![0; payload_len as usize];
        let payload_count = read_some(&mut reader, &mut payload)?;
        offset += payload_count as u64;
        if payload_count != payload.len() {
            reason = TailReason::TruncatedPayload;
            break;
        }
        if crc32(&header[4..20], &payload) != u32::from_le_bytes(header[20..24].try_into().unwrap())
        {
            reason = TailReason::ChecksumMismatch;
            break;
        }
        if kind == 1 {
            match decode_operation(&payload) {
                Some(op) => pending.push(op),
                None => {
                    reason = TailReason::InvalidTransaction;
                    break;
                }
            }
        } else {
            if !payload.is_empty() {
                reason = TailReason::InvalidTransaction;
                break;
            }
            for op in pending.drain(..) {
                match op {
                    Operation::Put(k, v) => {
                        state.insert(k, v);
                    }
                    Operation::Delete(k) => {
                        state.remove(&k);
                    }
                }
            }
            committed += 1;
            committed_boundary = offset;
        }
        records += 1;
        expected_sequence = expected_sequence.saturating_add(1);
    }
    if matches!(reason, TailReason::CleanEof) && !pending.is_empty() {
        reason = TailReason::UncommittedTransaction;
    }
    let state = state
        .into_iter()
        .map(|(key, value)| KeyValue { key, value })
        .collect();
    Ok(RecoveryReport {
        valid_prefix_bytes: committed_boundary,
        input_bytes: offset,
        valid_records: records,
        committed_transactions: committed,
        discarded_tail_reason: reason,
        state,
    })
}

fn read_some<R: Read>(reader: &mut R, buffer: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buffer.len() {
        match reader.read(&mut buffer[total..])? {
            0 => break,
            n => total += n,
        }
    }
    Ok(total)
}

fn decode_operation(payload: &[u8]) -> Option<Operation> {
    if payload.len() < 9 {
        return None;
    }
    let key_len = u32::from_le_bytes(payload[1..5].try_into().ok()?) as usize;
    let value_len = u32::from_le_bytes(payload[5..9].try_into().ok()?) as usize;
    if 9usize.checked_add(key_len)?.checked_add(value_len)? != payload.len() {
        return None;
    }
    let key = payload[9..9 + key_len].to_vec();
    let value = payload[9 + key_len..].to_vec();
    match (payload[0], value_len) {
        (1, _) => Some(Operation::Put(key, value)),
        (2, 0) => Some(Operation::Delete(key)),
        _ => None,
    }
}

fn crc32(header: &[u8], payload: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in header.iter().chain(payload) {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commits_replay_and_torn_tails_are_excluded() {
        let mut bytes = encode_transaction(1, &[Operation::Put(b"a".to_vec(), b"1".to_vec())]);
        let boundary = bytes.len();
        bytes.extend_from_slice(b"WA");
        let report = recover(bytes.as_slice(), Limits::default()).unwrap();
        assert_eq!(report.valid_prefix_bytes, boundary as u64);
        assert_eq!(report.state[0].key, b"a");
        assert_eq!(report.state[0].value, b"1");
        assert!(matches!(
            report.discarded_tail_reason,
            TailReason::TruncatedHeader
        ));
    }
}
