//! Read-only analyzer for a compact, checksummed framed WAL format.
use std::io::{self, Read};

const MAGIC: &[u8; 4] = b"FWAL";
const VERSION: u8 = 1;
const HEADER_LEN: usize = 12;
const MAX_PAYLOAD: usize = 1024 * 1024;
const COMMIT: u8 = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RecordType {
    Data = 1,
    Commit = COMMIT,
}

#[derive(Clone, Debug)]
pub struct Record {
    pub sequence: u64,
    pub record_type: RecordType,
    pub payload_len: u32,
    pub offset: u64,
    pub end_offset: u64,
    pub committed: bool,
}

#[derive(Clone, Debug)]
pub enum Finding {
    IncompleteHeader,
    IncompletePayload,
    ChecksumMismatch,
    SequenceDiscontinuity,
    InvalidRecord,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub offset: u64,
    pub sequence: Option<u64>,
    pub finding: Finding,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub format: &'static str,
    pub version: u8,
    pub input_bytes: u64,
    pub records: Vec<Record>,
    pub diagnostics: Vec<Diagnostic>,
    pub valid_committed_prefix_bytes: u64,
    pub valid_committed_sequence: Option<u64>,
    pub complete_uncommitted_records: Vec<u64>,
    pub recovery_boundary_offset: u64,
    pub termination: &'static str,
}

impl Report {
    /// Serialize the stable versioned report schema as JSON.
    pub fn to_json(&self) -> String {
        let records = self.records.iter().map(|record| format!(
            "{{\"sequence\":{},\"record_type\":\"{}\",\"payload_len\":{},\"offset\":{},\"end_offset\":{},\"committed\":{}}}",
            record.sequence,
            if record.record_type == RecordType::Data { "data" } else { "commit" },
            record.payload_len, record.offset, record.end_offset, record.committed
        )).collect::<Vec<_>>().join(",");
        let diagnostics = self
            .diagnostics
            .iter()
            .map(|diagnostic| {
                format!(
                    "{{\"offset\":{},\"sequence\":{},\"finding\":\"{}\"}}",
                    diagnostic.offset,
                    diagnostic
                        .sequence
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "null".to_string()),
                    match diagnostic.finding {
                        Finding::IncompleteHeader => "incomplete_header",
                        Finding::IncompletePayload => "incomplete_payload",
                        Finding::ChecksumMismatch => "checksum_mismatch",
                        Finding::SequenceDiscontinuity => "sequence_discontinuity",
                        Finding::InvalidRecord => "invalid_record",
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let uncommitted = self
            .complete_uncommitted_records
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        format!("{{\"format\":\"{}\",\"version\":{},\"input_bytes\":{},\"records\":[{}],\"diagnostics\":[{}],\"valid_committed_prefix_bytes\":{},\"valid_committed_sequence\":{},\"complete_uncommitted_records\":[{}],\"recovery_boundary_offset\":{},\"termination\":\"{}\"}}",
            self.format, self.version, self.input_bytes, records, diagnostics,
            self.valid_committed_prefix_bytes,
            self.valid_committed_sequence.map(|value| value.to_string()).unwrap_or_else(|| "null".to_string()),
            uncommitted, self.recovery_boundary_offset, self.termination)
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    // FNV-1a provides a compact deterministic corruption detector, not authentication.
    bytes.iter().fold(0x811c9dc5u32, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x01000193)
    })
}

pub fn encode_record(
    sequence: u64,
    record_type: RecordType,
    payload: &[u8],
) -> io::Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "payload exceeds 1 MiB",
        ));
    }
    if record_type == RecordType::Commit && !payload.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "commit payload must be empty",
        ));
    }
    let mut body = Vec::with_capacity(13 + payload.len());
    body.extend_from_slice(&sequence.to_le_bytes());
    body.push(record_type as u8);
    body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    body.extend_from_slice(payload);
    let sum = checksum(&body);
    let mut out = body;
    out.extend_from_slice(&sum.to_le_bytes());
    Ok(out)
}

pub fn encode_log(records: &[(u64, RecordType, Vec<u8>)]) -> io::Result<Vec<u8>> {
    let mut out = Vec::from(MAGIC.as_slice());
    out.push(VERSION);
    out.extend_from_slice(&[0; 3]);
    let header_sum = checksum(&out);
    out.extend_from_slice(&header_sum.to_le_bytes());
    for (sequence, kind, payload) in records {
        out.extend_from_slice(&encode_record(*sequence, *kind, payload)?);
    }
    Ok(out)
}

pub fn scan<R: Read>(mut reader: R) -> io::Result<Report> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    analyze(&bytes)
}

pub fn analyze(bytes: &[u8]) -> io::Result<Report> {
    if bytes.len() < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated or missing file header",
        ));
    }
    if &bytes[..4] != MAGIC
        || bytes[4] != VERSION
        || bytes[5..8] != [0; 3]
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) != checksum(&bytes[..8])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid file header",
        ));
    }
    let mut records = Vec::new();
    let mut diagnostics = Vec::new();
    let mut offset = HEADER_LEN;
    let mut expected_sequence = 1u64;
    let mut chain_valid = true;
    let mut committed_end = HEADER_LEN;
    let mut committed_sequence = None;
    let mut transaction_data = Vec::new();
    let mut term = "clean_eof";
    while offset < bytes.len() {
        let start = offset;
        let remaining = bytes.len() - offset;
        if remaining < 13 {
            diagnostics.push(Diagnostic {
                offset: start as u64,
                sequence: None,
                finding: Finding::IncompleteHeader,
            });
            term = "incomplete_header";
            break;
        }
        let sequence = u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        let raw_type = bytes[offset + 8];
        let payload_len = u32::from_le_bytes(bytes[offset + 9..offset + 13].try_into().unwrap());
        if payload_len as usize > MAX_PAYLOAD
            || !matches!(raw_type, 1 | COMMIT)
            || (raw_type == COMMIT && payload_len != 0)
        {
            diagnostics.push(Diagnostic {
                offset: start as u64,
                sequence: Some(sequence),
                finding: Finding::InvalidRecord,
            });
            term = "invalid_record";
            break;
        }
        let total = 13usize + payload_len as usize + 4;
        if remaining < total {
            diagnostics.push(Diagnostic {
                offset: start as u64,
                sequence: Some(sequence),
                finding: Finding::IncompletePayload,
            });
            term = "incomplete_payload";
            break;
        }
        let end = offset + total;
        let got = u32::from_le_bytes(bytes[end - 4..end].try_into().unwrap());
        let valid_checksum = got == checksum(&bytes[offset..end - 4]);
        let continuous = sequence == expected_sequence;
        if chain_valid && !continuous {
            diagnostics.push(Diagnostic {
                offset: start as u64,
                sequence: Some(sequence),
                finding: Finding::SequenceDiscontinuity,
            });
            chain_valid = false;
            term = "sequence_discontinuity";
        }
        if chain_valid && !valid_checksum {
            diagnostics.push(Diagnostic {
                offset: start as u64,
                sequence: Some(sequence),
                finding: Finding::ChecksumMismatch,
            });
            chain_valid = false;
            term = "checksum_mismatch";
        }
        let kind = if raw_type == COMMIT {
            RecordType::Commit
        } else {
            RecordType::Data
        };
        let is_committed = kind == RecordType::Commit && chain_valid;
        records.push(Record {
            sequence,
            record_type: kind,
            payload_len,
            offset: start as u64,
            end_offset: end as u64,
            committed: is_committed,
        });
        if chain_valid {
            expected_sequence = sequence.wrapping_add(1);
            if kind == RecordType::Data {
                transaction_data.push(records.len() - 1);
            }
            if is_committed {
                committed_end = end;
                committed_sequence = Some(sequence);
                for index in transaction_data.drain(..) {
                    records[index].committed = true;
                }
            }
        }
        offset = end;
    }
    let complete_uncommitted_records = records
        .iter()
        .filter(|record| !record.committed)
        .map(|record| record.sequence)
        .collect();
    Ok(Report {
        format: "framed-wal-recovery",
        version: VERSION,
        input_bytes: bytes.len() as u64,
        records,
        diagnostics,
        valid_committed_prefix_bytes: committed_end as u64,
        valid_committed_sequence: committed_sequence,
        complete_uncommitted_records,
        recovery_boundary_offset: committed_end as u64,
        termination: term,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn committed_prefix_and_uncommitted_tail_are_separate() {
        let bytes = encode_log(&[
            (1, RecordType::Data, b"a".to_vec()),
            (2, RecordType::Commit, vec![]),
            (3, RecordType::Data, b"b".to_vec()),
        ])
        .unwrap();
        let report = analyze(&bytes).unwrap();
        assert_eq!(report.valid_committed_sequence, Some(2));
        assert_eq!(report.complete_uncommitted_records, vec![3]);
        assert_eq!(report.termination, "clean_eof");
    }
    #[test]
    fn scanner_classifies_partial_and_corrupt_records() {
        let mut bytes = encode_log(&[(1, RecordType::Data, b"payload".to_vec())]).unwrap();
        bytes.pop();
        assert!(matches!(
            analyze(&bytes).unwrap().diagnostics[0].finding,
            Finding::IncompletePayload
        ));
        let mut bytes = encode_log(&[(1, RecordType::Data, b"payload".to_vec())]).unwrap();
        *bytes.last_mut().unwrap() ^= 0x80;
        assert!(matches!(
            analyze(&bytes).unwrap().diagnostics[0].finding,
            Finding::ChecksumMismatch
        ));
    }

    #[test]
    fn scanner_classifies_incomplete_header_and_sequence_gap() {
        let gap = encode_log(&[
            (1, RecordType::Data, b"ok".to_vec()),
            (2, RecordType::Commit, vec![]),
            (4, RecordType::Data, b"gap".to_vec()),
        ])
        .unwrap();
        let report = analyze(&gap).unwrap();
        assert!(matches!(
            report.diagnostics[0].finding,
            Finding::SequenceDiscontinuity
        ));
        let mut torn = encode_log(&[(1, RecordType::Data, b"payload".to_vec())]).unwrap();
        torn.truncate(torn.len() - 2);
        assert!(matches!(
            analyze(&torn).unwrap().diagnostics[0].finding,
            Finding::IncompletePayload
        ));
    }
}
