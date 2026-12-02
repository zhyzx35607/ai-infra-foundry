use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

const MAGIC: &[u8; 4] = b"WAL1";
const HEADER_LEN: usize = 16;
const RECORD_HEADER_LEN: usize = 16;
const MAX_RECORD_LEN: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_records: u64,
    pub max_segments: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 1 << 30,
            max_records: 1_000_000,
            max_segments: 10_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentSpec {
    pub path: String,
    #[serde(default)]
    pub ordinal: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Record {
    pub sequence: u64,
    pub offset: u64,
    pub length: u32,
    pub checksum_valid: bool,
}
#[derive(Debug, Clone, Serialize)]
pub struct SegmentFinding {
    pub path: String,
    pub declared_ordinal: Option<u64>,
    pub records: Vec<Record>,
    pub first_sequence: Option<u64>,
    pub last_sequence: Option<u64>,
    pub bytes_read: u64,
    pub truncated_tail_bytes: u64,
    pub findings: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub segments: Vec<SegmentFinding>,
    pub ordered_paths: Vec<String>,
    pub sequence_gaps: Vec<Gap>,
    pub duplicate_sequences: Vec<u64>,
    pub out_of_order_segments: Vec<String>,
    pub recovery_boundary: Option<u64>,
    pub limits_reached: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Gap {
    pub after: u64,
    pub before: u64,
}

#[derive(Debug)]
pub struct Error(String);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self(e.to_string())
    }
}
fn fail<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error(s.into()))
}
fn u32le(b: &[u8]) -> u32 {
    u32::from_le_bytes(b.try_into().unwrap())
}
fn u64le(b: &[u8]) -> u64 {
    u64::from_le_bytes(b.try_into().unwrap())
}
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}
fn read_up_to<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        let got = r.read(&mut buf[n..])?;
        if got == 0 {
            break;
        }
        n += got;
    }
    Ok(n)
}
fn inspect_reader<R: Read>(
    mut input: R,
    path: String,
    ordinal: Option<u64>,
    remaining: &mut u64,
    records_left: &mut u64,
) -> Result<SegmentFinding, Error> {
    let mut findings = Vec::new();
    let mut records = Vec::new();
    let mut consumed = 0u64;
    let mut torn = 0;
    if *remaining < HEADER_LEN as u64 {
        return fail("byte limit cannot fit segment header");
    }
    let mut header = [0u8; HEADER_LEN];
    let n = read_up_to(&mut input, &mut header)?;
    consumed += n as u64;
    *remaining -= n as u64;
    if n != HEADER_LEN {
        return fail(format!(
            "{path}: truncated segment header ({n}/{HEADER_LEN})"
        ));
    }
    if &header[..4] != MAGIC {
        return fail(format!("{path}: invalid segment magic"));
    }
    let declared = u64le(&header[4..12]);
    if crc32(&header[..12]) != u32le(&header[12..16]) {
        findings.push("header_checksum_failure".into());
    }
    if ordinal.is_some_and(|o| o != declared) {
        findings.push("ordinal_mismatch".into());
    }
    loop {
        if *records_left == 0 {
            findings.push("max_records".into());
            break;
        }
        if *remaining < RECORD_HEADER_LEN as u64 {
            findings.push("max_bytes".into());
            break;
        }
        let mut rh = [0u8; RECORD_HEADER_LEN];
        let n = read_up_to(&mut input, &mut rh)?;
        consumed += n as u64;
        *remaining -= n as u64;
        if n == 0 {
            break;
        }
        if n != RECORD_HEADER_LEN {
            torn = n as u64;
            findings.push("truncated_record_header".into());
            break;
        }
        let sequence = u64le(&rh[..8]);
        let length = u32le(&rh[8..12]);
        let expected = u32le(&rh[12..16]);
        if length as usize > MAX_RECORD_LEN {
            findings.push("record_length_exceeds_safety_limit".into());
            break;
        }
        if length as u64 > *remaining {
            findings.push("max_bytes".into());
            break;
        }
        let mut payload = vec![0u8; length as usize];
        let n = read_up_to(&mut input, &mut payload)?;
        consumed += n as u64;
        *remaining -= n as u64;
        if n != length as usize {
            torn = n as u64;
            findings.push("truncated_record_payload".into());
            break;
        }
        let mut checked = rh[..12].to_vec();
        checked.extend_from_slice(&payload);
        let valid = crc32(&checked) == expected;
        if !valid {
            findings.push(format!("checksum_failure:{sequence}"));
        }
        records.push(Record {
            sequence,
            offset: consumed - length as u64 - RECORD_HEADER_LEN as u64,
            length,
            checksum_valid: valid,
        });
        *records_left -= 1;
    }
    let first_sequence = records.first().map(|r| r.sequence);
    let last_sequence = records.last().map(|r| r.sequence);
    if records.windows(2).any(|w| w[1].sequence <= w[0].sequence) {
        findings.push("non_increasing_sequences_within_segment".into());
    }
    Ok(SegmentFinding {
        path,
        declared_ordinal: Some(declared),
        records,
        first_sequence,
        last_sequence,
        bytes_read: consumed,
        truncated_tail_bytes: torn,
        findings,
    })
}

pub fn inspect_segments(
    specs: &[SegmentSpec],
    base: &Path,
    limits: Limits,
) -> Result<AuditReport, Error> {
    if specs.len() > limits.max_segments {
        return fail("segment count exceeds max_segments");
    }
    let mut remaining = limits.max_bytes;
    let mut records_left = limits.max_records;
    let mut segments = Vec::new();
    let mut limits_reached = Vec::new();
    for spec in specs {
        if remaining < HEADER_LEN as u64 {
            limits_reached.push("max_bytes".into());
            break;
        }
        if records_left == 0 {
            limits_reached.push("max_records".into());
            break;
        }
        let path = base.join(&spec.path);
        let file = File::open(&path).map_err(|e| Error(format!("{}: {e}", path.display())))?;
        let finding = inspect_reader(
            file,
            spec.path.clone(),
            spec.ordinal,
            &mut remaining,
            &mut records_left,
        )?;
        if finding.findings.iter().any(|f| f == "max_bytes") && remaining == 0 {
            limits_reached.push("max_bytes".into());
        }
        if finding.findings.iter().any(|f| f == "max_records") && records_left == 0 {
            limits_reached.push("max_records".into());
        }
        segments.push(finding);
    }
    let mut ordered_indices: Vec<usize> = (0..segments.len()).collect();
    ordered_indices.sort_by_key(|&i| {
        (
            segments[i].first_sequence.unwrap_or(u64::MAX),
            segments[i].declared_ordinal.unwrap_or(u64::MAX),
            segments[i].path.clone(),
        )
    });
    let ordered_paths = ordered_indices
        .iter()
        .map(|&i| segments[i].path.clone())
        .collect::<Vec<_>>();
    let mut out_of_order_segments = Vec::new();
    let input_rank: std::collections::HashMap<_, _> = specs
        .iter()
        .enumerate()
        .map(|(i, s)| (s.path.as_str(), i))
        .collect();
    let mut previous = None;
    for (rank, &idx) in ordered_indices.iter().enumerate() {
        if let Some(&given) = input_rank.get(segments[idx].path.as_str()) {
            if given != rank {
                out_of_order_segments.push(segments[idx].path.clone());
            }
        }
        if let (Some(prev), Some(first)) = (previous, segments[idx].first_sequence) {
            if first < prev {
                out_of_order_segments.push(segments[idx].path.clone());
            }
        }
        previous = segments[idx].last_sequence.or(previous);
    }
    out_of_order_segments.sort();
    out_of_order_segments.dedup();
    let mut all_records = segments
        .iter()
        .flat_map(|s| s.records.iter())
        .collect::<Vec<_>>();
    let mut seqs = all_records
        .iter()
        .filter(|r| r.checksum_valid)
        .map(|r| r.sequence)
        .collect::<Vec<_>>();
    seqs.sort_unstable();
    let mut duplicate_sequences = Vec::new();
    let mut sequence_gaps = Vec::new();
    for pair in seqs.windows(2) {
        if pair[0] == pair[1] {
            if duplicate_sequences.last() != Some(&pair[0]) {
                duplicate_sequences.push(pair[0]);
            }
        } else if pair[1] > pair[0].saturating_add(1) {
            sequence_gaps.push(Gap {
                after: pair[0],
                before: pair[1],
            });
        }
    }
    all_records.sort_by_key(|r| r.sequence);
    let recovery_boundary = all_records.first().and_then(|first| {
        if !first.checksum_valid {
            return None;
        }
        let mut boundary = first.sequence;
        for record in all_records.iter().skip(1) {
            if record.sequence == boundary {
                continue;
            }
            if record.sequence != boundary.saturating_add(1) || !record.checksum_valid {
                break;
            }
            boundary = record.sequence;
        }
        Some(boundary)
    });
    Ok(AuditReport {
        segments,
        ordered_paths,
        sequence_gaps,
        duplicate_sequences,
        out_of_order_segments,
        recovery_boundary,
        limits_reached,
    })
}

pub fn directory_manifest(dir: &Path) -> Result<Vec<SegmentSpec>, Error> {
    let mut paths = std::fs::read_dir(dir)?
        .map(|entry| entry.map_err(Error::from))
        .collect::<Result<Vec<_>, _>>()?;
    paths.retain(|e| e.path().is_file());
    paths.sort_by_key(|e| e.file_name());
    Ok(paths
        .into_iter()
        .map(|e| SegmentSpec {
            path: e.file_name().to_string_lossy().into_owned(),
            ordinal: None,
        })
        .collect())
}

pub fn read_manifest(path: &Path) -> Result<Vec<SegmentSpec>, Error> {
    let text = std::fs::read_to_string(path)?;
    if path.extension().and_then(|x| x.to_str()) == Some("jsonl") {
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l).map_err(|e| Error(format!("invalid JSONL manifest: {e}")))
            })
            .collect()
    } else {
        serde_json::from_str(&text).map_err(|e| Error(format!("invalid JSON manifest: {e}")))
    }
}
