use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordKind {
    Put { key: String, value: String },
    Delete { key: String },
    Commit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WalRecord {
    pub transaction_id: u64,
    pub sequence: u64,
    pub kind: RecordKind,
    pub checksum: u32,
}

impl WalRecord {
    pub fn new(transaction_id: u64, sequence: u64, kind: RecordKind) -> Self {
        let checksum = checksum(transaction_id, sequence, &kind);
        Self { transaction_id, sequence, kind, checksum }
    }
    pub fn checksum_valid(&self) -> bool {
        self.checksum == checksum(self.transaction_id, self.sequence, &self.kind)
    }
}

fn checksum(transaction_id: u64, sequence: u64, kind: &RecordKind) -> u32 {
    let mut hash = 0x811c9dc5u32;
    for byte in transaction_id.to_be_bytes().into_iter().chain(sequence.to_be_bytes()).chain(
        serde_json::to_vec(kind).expect("record kind serializes"),
    ) {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x01000193);
    }
    hash
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Boundary { Append, Flush, Commit }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashPoint { pub boundary: Boundary, pub after_record: usize }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recovery {
    pub state: BTreeMap<String, String>,
    pub committed_transactions: Vec<u64>,
    pub discarded_records: Vec<WalRecord>,
    pub violations: Vec<String>,
}

pub fn recover(records: &[WalRecord]) -> Recovery {
    let mut state = BTreeMap::new();
    let mut committed = Vec::new();
    let mut discarded = Vec::new();
    let mut violations = Vec::new();
    let mut expected = 1u64;
    let mut pending: BTreeMap<u64, Vec<WalRecord>> = BTreeMap::new();
    for record in records {
        if record.sequence != expected {
            violations.push(format!("sequence gap: expected {expected}, observed {}", record.sequence));
            discarded.push(record.clone());
            expected = record.sequence.saturating_add(1);
            continue;
        }
        expected = expected.saturating_add(1);
        if !record.checksum_valid() {
            violations.push(format!("checksum mismatch at sequence {}", record.sequence));
            discarded.push(record.clone());
            continue;
        }
        if matches!(record.kind, RecordKind::Commit) {
            if let Some(changes) = pending.remove(&record.transaction_id) {
                for change in changes {
                    match change.kind {
                        RecordKind::Put { key, value } => { state.insert(key, value); }
                        RecordKind::Delete { key } => { state.remove(&key); }
                        RecordKind::Commit => unreachable!(),
                    }
                }
                committed.push(record.transaction_id);
            } else {
                violations.push(format!("commit without transaction records: {}", record.transaction_id));
                discarded.push(record.clone());
            }
        } else {
            pending.entry(record.transaction_id).or_default().push(record.clone());
        }
    }
    discarded.extend(pending.into_values().flatten());
    Recovery { state, committed_transactions: committed, discarded_records: discarded, violations }
}

pub fn crash_schedule(record_count: usize, write_boundaries: bool, fsync_boundaries: bool) -> Vec<CrashPoint> {
    let mut schedule = Vec::new();
    if write_boundaries { schedule.extend((1..=record_count).map(|n| CrashPoint { boundary: Boundary::Append, after_record: n })); }
    if fsync_boundaries { schedule.extend((1..=record_count).map(|n| CrashPoint { boundary: Boundary::Flush, after_record: n })); }
    schedule.push(CrashPoint { boundary: Boundary::Commit, after_record: record_count });
    schedule
}

pub fn simulate(records: &[WalRecord], crash: &CrashPoint, require_fsync: bool) -> Recovery {
    let visible = match crash.boundary {
        Boundary::Append if require_fsync => 0,
        Boundary::Append => crash.after_record.min(records.len()),
        Boundary::Flush => crash.after_record.min(records.len()),
        Boundary::Commit => records.len(),
    };
    recover(&records[..visible])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<WalRecord> {
        vec![WalRecord::new(7,1,RecordKind::Put{key:"a".into(),value:"1".into()}), WalRecord::new(7,2,RecordKind::Commit), WalRecord::new(8,3,RecordKind::Put{key:"b".into(),value:"2".into()}), WalRecord::new(8,4,RecordKind::Commit)]
    }
    #[test]
    fn transaction_requires_commit_and_fsync_when_configured() {
        let records = fixture();
        assert_eq!(recover(&records[..1]).state.len(), 0);
        assert_eq!(simulate(&records, &CrashPoint{boundary:Boundary::Append,after_record:4}, true).state.len(), 0);
        assert_eq!(simulate(&records, &CrashPoint{boundary:Boundary::Flush,after_record:2}, true).state.len(), 1);
        assert_eq!(simulate(&records, &CrashPoint{boundary:Boundary::Flush,after_record:4}, false).state.len(), 2);
    }
    #[test]
    fn rejects_truncated_reordered_and_corrupt_inputs() {
        let mut records = fixture();
        assert_eq!(recover(&records[..3]).committed_transactions, vec![7]);
        records.swap(0, 1);
        assert!(!recover(&records).violations.is_empty());
        let mut corrupt = fixture(); corrupt[0].checksum ^= 1;
        assert!(recover(&corrupt).violations.iter().any(|v| v.contains("checksum")));
    }
}
