use serde::{Deserialize, Serialize};

/// A transaction operation or the transaction's atomic commit marker.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecordKind {
    Put { key: String, value: String },
    Delete { key: String },
    Commit,
}

/// One checksummed WAL record. Sequence numbers are global and start at 1.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WalRecord {
    pub transaction_id: u64,
    pub sequence: u64,
    pub kind: RecordKind,
    pub checksum: u32,
}

impl WalRecord {
    pub fn new(transaction_id: u64, sequence: u64, kind: RecordKind) -> Self {
        let checksum = checksum(transaction_id, sequence, &kind);
        Self {
            transaction_id,
            sequence,
            kind,
            checksum,
        }
    }

    pub fn checksum_valid(&self) -> bool {
        self.checksum == checksum(self.transaction_id, self.sequence, &self.kind)
    }

    /// Compute the checksum used by this format for a record's current fields.
    pub fn expected_checksum(&self) -> u32 {
        checksum(self.transaction_id, self.sequence, &self.kind)
    }
}

// FNV-1a is intentionally used as a compact corruption detector, not as an
// authenticity mechanism. Length-prefixing text keeps the encoding unambiguous.
fn checksum(transaction_id: u64, sequence: u64, kind: &RecordKind) -> u32 {
    let mut hash = 0x811c9dc5u32;
    feed(&mut hash, &transaction_id.to_be_bytes());
    feed(&mut hash, &sequence.to_be_bytes());
    match kind {
        RecordKind::Put { key, value } => {
            feed(&mut hash, &[1]);
            feed(&mut hash, &(key.len() as u64).to_be_bytes());
            feed(&mut hash, key.as_bytes());
            feed(&mut hash, &(value.len() as u64).to_be_bytes());
            feed(&mut hash, value.as_bytes());
        }
        RecordKind::Delete { key } => {
            feed(&mut hash, &[2]);
            feed(&mut hash, &(key.len() as u64).to_be_bytes());
            feed(&mut hash, key.as_bytes());
        }
        RecordKind::Commit => feed(&mut hash, &[3]),
    }
    hash
}

fn feed(hash: &mut u32, bytes: &[u8]) {
    for byte in bytes {
        *hash = (*hash ^ u32::from(*byte)).wrapping_mul(0x01000193);
    }
}
