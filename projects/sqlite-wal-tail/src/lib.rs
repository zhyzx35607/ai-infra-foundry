//! Read-only SQLite WAL inspection primitives.
use serde::Serialize;
use std::fmt;

const WAL_MAGIC_LE: u32 = 0x377f0682;
const WAL_MAGIC_BE: u32 = 0x377f0683;
const WAL_VERSION: u32 = 3_007_000;
const HEADER_LEN: usize = 32;
const FRAME_HEADER_LEN: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumOrder {
    Little,
    Big,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WalHeader {
    pub version: u32,
    pub page_size: u32,
    pub checkpoint_sequence: u32,
    pub salt1: u32,
    pub salt2: u32,
    pub checksum1: u32,
    pub checksum2: u32,
    pub checksum_order: ChecksumOrder,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Frame {
    pub index: u64,
    pub offset: u64,
    pub page_number: u32,
    pub commit_database_pages: u32,
    pub salt1: u32,
    pub salt2: u32,
    pub checksum1: u32,
    pub checksum2: u32,
    pub checksum_valid: bool,
}
impl Frame {
    pub fn is_commit(&self) -> bool {
        self.commit_database_pages != 0
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Transaction {
    pub first_frame: u64,
    pub last_frame: u64,
    pub frame_count: u64,
    pub database_pages: u32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub offset: u64,
    pub frame_index: Option<u64>,
    pub kind: DiagnosticKind,
    pub message: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    IncompleteTail,
    InvalidPageNumber,
    SaltMismatch,
    ChecksumMismatch,
    SequenceGap,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Analysis {
    pub header: WalHeader,
    pub frames: Vec<Frame>,
    pub transactions: Vec<Transaction>,
    pub diagnostics: Vec<Diagnostic>,
    pub complete_bytes: u64,
    pub input_bytes: u64,
    pub committed_frame_count: u64,
    pub uncommitted_frame_count: u64,
    pub estimated_checkpointed_frames: u64,
    pub retained_pages: Vec<u32>,
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_input_bytes: u64,
    pub max_frames: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_input_bytes: 256 * 1024 * 1024,
            max_frames: 1_000_000,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalError {
    InputTooLarge { size: u64, limit: u64 },
    TooShort,
    BadMagic,
    HeaderChecksumMismatch,
    UnsupportedVersion(u32),
    InvalidPageSize(u32),
    FrameLimit(u64),
}
impl fmt::Display for WalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { size, limit } => {
                write!(f, "input size {size} exceeds limit {limit}")
            }
            Self::TooShort => write!(f, "WAL header is truncated"),
            Self::BadMagic => write!(f, "invalid WAL magic"),
            Self::HeaderChecksumMismatch => write!(f, "WAL header checksum mismatch"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported WAL version {v}"),
            Self::InvalidPageSize(p) => write!(f, "invalid WAL page size {p}"),
            Self::FrameLimit(n) => write!(f, "frame count exceeds limit {n}"),
        }
    }
}
impl std::error::Error for WalError {}
fn u32be(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}
fn checksum_word(b: &[u8], order: ChecksumOrder) -> u32 {
    match order {
        ChecksumOrder::Little => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        ChecksumOrder::Big => u32::from_be_bytes([b[0], b[1], b[2], b[3]]),
    }
}
/// SQLite's rolling checksum over 8-byte pairs, continuing from `initial`.
pub fn wal_checksum(data: &[u8], order: ChecksumOrder, initial: (u32, u32)) -> (u32, u32) {
    let (mut s1, mut s2) = initial;
    let (chunks, _) = data.as_chunks::<8>();
    for chunk in chunks {
        s1 = s1
            .wrapping_add(checksum_word(&chunk[..4], order))
            .wrapping_add(s2);
        s2 = s2
            .wrapping_add(checksum_word(&chunk[4..], order))
            .wrapping_add(s1);
    }
    (s1, s2)
}
fn decode_header(bytes: &[u8]) -> Result<WalHeader, WalError> {
    if bytes.len() < HEADER_LEN {
        return Err(WalError::TooShort);
    }
    let magic = u32be(&bytes[..4]);
    let order = match magic {
        WAL_MAGIC_LE => ChecksumOrder::Little,
        WAL_MAGIC_BE => ChecksumOrder::Big,
        _ => return Err(WalError::BadMagic),
    };
    let version = u32be(&bytes[4..8]);
    if version != WAL_VERSION {
        return Err(WalError::UnsupportedVersion(version));
    }
    let raw = u32be(&bytes[8..12]);
    let page_size = if raw == 1 { 65536 } else { raw };
    if !(512..=65536).contains(&page_size) || !page_size.is_power_of_two() {
        return Err(WalError::InvalidPageSize(raw));
    }
    let stored = (u32be(&bytes[24..28]), u32be(&bytes[28..32]));
    let calculated = wal_checksum(&bytes[..24], order, (0, 0));
    // A bad header checksum is a parse failure; its contents cannot safely frame the input.
    if stored != calculated {
        return Err(WalError::HeaderChecksumMismatch);
    }
    Ok(WalHeader {
        version,
        page_size,
        checkpoint_sequence: u32be(&bytes[12..16]),
        salt1: u32be(&bytes[16..20]),
        salt2: u32be(&bytes[20..24]),
        checksum1: stored.0,
        checksum2: stored.1,
        checksum_order: order,
    })
}
/// Analyze an in-memory WAL byte slice without modifying it. Malformed tails are diagnostics.
pub fn analyze(bytes: &[u8], limits: Limits) -> Result<Analysis, WalError> {
    let input_bytes = bytes.len() as u64;
    if input_bytes > limits.max_input_bytes {
        return Err(WalError::InputTooLarge {
            size: input_bytes,
            limit: limits.max_input_bytes,
        });
    }
    let header = decode_header(bytes)?;
    let frame_size = FRAME_HEADER_LEN + header.page_size as usize;
    let available = bytes.len() - HEADER_LEN;
    let possible = available / frame_size;
    if possible as u64 > limits.max_frames {
        return Err(WalError::FrameLimit(limits.max_frames));
    }
    let mut diagnostics = Vec::new();
    let mut frames = Vec::with_capacity(possible);
    let mut frame_validity = Vec::with_capacity(possible);
    let mut prior = (header.checksum1, header.checksum2);
    let mut valid_chain = true;
    for idx in 0..possible {
        let off = HEADER_LEN + idx * frame_size;
        let fh = &bytes[off..off + FRAME_HEADER_LEN];
        let page_number = u32be(&fh[..4]);
        let commit = u32be(&fh[4..8]);
        let salt1 = u32be(&fh[8..12]);
        let salt2 = u32be(&fh[12..16]);
        let got = (u32be(&fh[16..20]), u32be(&fh[20..24]));
        let salt_ok = salt1 == header.salt1 && salt2 == header.salt2;
        let expected = wal_checksum(&bytes[off..off + 8], header.checksum_order, prior);
        let expected = wal_checksum(
            &bytes[off + FRAME_HEADER_LEN..off + frame_size],
            header.checksum_order,
            expected,
        );
        let checksum_valid = got == expected;
        frame_validity.push(salt_ok && checksum_valid && page_number != 0);
        let frame_index = (idx + 1) as u64;
        if page_number == 0 {
            diagnostics.push(Diagnostic {
                offset: off as u64,
                frame_index: Some(frame_index),
                kind: DiagnosticKind::InvalidPageNumber,
                message: "page number is zero".into(),
            });
            valid_chain = false;
        }
        if !salt_ok {
            diagnostics.push(Diagnostic {
                offset: (off + 8) as u64,
                frame_index: Some(frame_index),
                kind: DiagnosticKind::SaltMismatch,
                message: "frame salts do not match WAL header".into(),
            });
            valid_chain = false;
        }
        if !checksum_valid {
            diagnostics.push(Diagnostic {
                offset: (off + 16) as u64,
                frame_index: Some(frame_index),
                kind: DiagnosticKind::ChecksumMismatch,
                message: "frame checksum mismatch".into(),
            });
            valid_chain = false;
        }
        if checksum_valid && salt_ok && page_number != 0 {
            prior = got;
        }
        frames.push(Frame {
            index: frame_index,
            offset: off as u64,
            page_number,
            commit_database_pages: commit,
            salt1,
            salt2,
            checksum1: got.0,
            checksum2: got.1,
            checksum_valid,
        });
    }
    let consumed = HEADER_LEN + possible * frame_size;
    if consumed < bytes.len() {
        diagnostics.push(Diagnostic {
            offset: consumed as u64,
            frame_index: None,
            kind: DiagnosticKind::IncompleteTail,
            message: format!(
                "{} trailing bytes do not form a complete frame",
                bytes.len() - consumed
            ),
        });
    }
    let mut transactions = Vec::new();
    let mut start: Option<u64> = None;
    for (fr, trusted) in frames.iter().zip(frame_validity) {
        // A commit marker after a broken checksum/salt chain cannot establish a
        // transaction boundary; only the contiguous verified prefix is trusted.
        if !trusted {
            break;
        }
        if start.is_none() {
            start = Some(fr.index);
        }
        if fr.is_commit() {
            let first = start.unwrap();
            transactions.push(Transaction {
                first_frame: first,
                last_frame: fr.index,
                frame_count: fr.index - first + 1,
                database_pages: fr.commit_database_pages,
            });
            start = None;
        }
    }
    let committed_frame_count = transactions.last().map_or(0, |t| t.last_frame);
    let uncommitted_frame_count = frames.len() as u64 - committed_frame_count;
    let mut pages = std::collections::BTreeSet::new();
    for fr in frames.iter().take(committed_frame_count as usize) {
        pages.insert(fr.page_number);
    }
    let estimated_checkpointed_frames = if valid_chain {
        committed_frame_count
    } else {
        0
    };
    let retained_pages = pages.into_iter().collect();
    Ok(Analysis {
        header,
        frames,
        transactions,
        diagnostics,
        complete_bytes: consumed as u64,
        input_bytes,
        committed_frame_count,
        uncommitted_frame_count,
        estimated_checkpointed_frames,
        retained_pages,
    })
}

pub type Report = Analysis;
pub type AnalyzeError = WalError;
impl Analysis {
    pub fn to_text(&self) -> String {
        let mut out = format!("SQLite WAL: page_size={} bytes, frames={}, committed={}, uncommitted={}, transactions={}, estimated_checkpointed={}, retained_pages={}\n", self.header.page_size, self.frames.len(), self.committed_frame_count, self.uncommitted_frame_count, self.transactions.len(), self.estimated_checkpointed_frames, self.retained_pages.len());
        for tx in &self.transactions {
            out.push_str(&format!(
                "transaction frames {}..={} ({} frames), database_pages={}\n",
                tx.first_frame, tx.last_frame, tx.frame_count, tx.database_pages
            ));
        }
        for d in &self.diagnostics {
            out.push_str(&format!(
                "diagnostic {:?} at byte {}{}: {}\n",
                d.kind,
                d.offset,
                d.frame_index
                    .map(|i| format!(" frame {i}"))
                    .unwrap_or_default(),
                d.message
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_wal() -> Vec<u8> {
        let mut bytes = vec![0; HEADER_LEN + FRAME_HEADER_LEN + 512];
        bytes[0..4].copy_from_slice(&WAL_MAGIC_LE.to_be_bytes());
        bytes[4..8].copy_from_slice(&WAL_VERSION.to_be_bytes());
        bytes[8..12].copy_from_slice(&512u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&7u32.to_be_bytes());
        bytes[16..20].copy_from_slice(&11u32.to_be_bytes());
        bytes[20..24].copy_from_slice(&13u32.to_be_bytes());
        let h = wal_checksum(&bytes[..24], ChecksumOrder::Little, (0, 0));
        bytes[24..28].copy_from_slice(&h.0.to_be_bytes());
        bytes[28..32].copy_from_slice(&h.1.to_be_bytes());
        let frame = HEADER_LEN;
        bytes[frame..frame + 4].copy_from_slice(&1u32.to_be_bytes());
        bytes[frame + 4..frame + 8].copy_from_slice(&1u32.to_be_bytes());
        bytes[frame + 8..frame + 12].copy_from_slice(&11u32.to_be_bytes());
        bytes[frame + 12..frame + 16].copy_from_slice(&13u32.to_be_bytes());
        let c = wal_checksum(&bytes[frame..frame + 8], ChecksumOrder::Little, h);
        let c = wal_checksum(&bytes[frame + FRAME_HEADER_LEN..], ChecksumOrder::Little, c);
        bytes[frame + 16..frame + 20].copy_from_slice(&c.0.to_be_bytes());
        bytes[frame + 20..frame + 24].copy_from_slice(&c.1.to_be_bytes());
        bytes
    }

    #[test]
    fn reconstructs_commit_and_reports_damaged_and_incomplete_tails() {
        let original = valid_wal();
        let report = analyze(&original, Limits::default()).unwrap();
        assert_eq!(report.transactions.len(), 1);
        assert_eq!(report.committed_frame_count, 1);
        assert_eq!(report.retained_pages, vec![1]);

        let mut damaged = original.clone();
        damaged[HEADER_LEN + 8] ^= 1;
        damaged[HEADER_LEN + FRAME_HEADER_LEN] ^= 1;
        let report = analyze(&damaged, Limits::default()).unwrap();
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::SaltMismatch));
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::ChecksumMismatch));
        assert_eq!(report.committed_frame_count, 0);
        assert!(report.transactions.is_empty());
        let mut incomplete = original.clone();
        incomplete.truncate(incomplete.len() - 2);
        let report = analyze(&incomplete, Limits::default()).unwrap();
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.kind == DiagnosticKind::IncompleteTail));
        assert_eq!(original, valid_wal());
    }
}
