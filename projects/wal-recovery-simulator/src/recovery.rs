use crate::{RecordKind, WalRecord};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// State reconstructed from valid committed transactions in a WAL.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Recovery {
    pub state: BTreeMap<String, String>,
    pub committed_transactions: Vec<u64>,
    pub discarded_records: Vec<WalRecord>,
    pub violations: Vec<String>,
    /// A simulated boundary acknowledged a commit that recovery did not restore.
    pub durability_violations: Vec<String>,
}

/// Validate a WAL and atomically apply each transaction when its commit marker is valid.
///
/// Sequence numbers are global, begin at one, and must be contiguous. A gap, reordering,
/// or checksum error invalidates the transaction containing the affected record. Other
/// transactions with valid records and commit markers can still be recovered.
pub fn recover(records: &[WalRecord]) -> Recovery {
    let mut state = BTreeMap::new();
    let mut committed_transactions = Vec::new();
    let mut violations = Vec::new();
    let mut discarded: Vec<(usize, WalRecord)> = Vec::new();
    let mut pending: BTreeMap<u64, Vec<(usize, WalRecord)>> = BTreeMap::new();
    let mut poisoned = BTreeSet::new();
    let mut closed = BTreeSet::new();
    let mut last_sequence: Option<u64> = None;

    for (index, record) in records.iter().enumerate() {
        let expected = match last_sequence {
            None => Some(1),
            Some(previous) => previous.checked_add(1),
        };
        if expected != Some(record.sequence) {
            let message = match expected {
                Some(expected) => format!(
                    "sequence ordering violation at record {}: expected {}, observed {}",
                    index + 1,
                    expected,
                    record.sequence
                ),
                None => format!(
                    "sequence ordering violation at record {}: sequence space exhausted before {}",
                    index + 1,
                    record.sequence
                ),
            };
            violations.push(message);
            poisoned.insert(record.transaction_id);
            discarded.push((index, record.clone()));
            // A forward gap establishes the only possible next sequence. A backward or
            // duplicate record does not move the high-water mark.
            if last_sequence.is_none_or(|previous| record.sequence > previous) {
                last_sequence = Some(record.sequence);
            }
            continue;
        }
        last_sequence = Some(record.sequence);

        if !record.checksum_valid() {
            violations.push(format!(
                "checksum mismatch at sequence {} (transaction {})",
                record.sequence, record.transaction_id
            ));
            poisoned.insert(record.transaction_id);
            discarded.push((index, record.clone()));
            continue;
        }

        if closed.contains(&record.transaction_id) {
            violations.push(format!(
                "record after transaction {} was closed at sequence {}",
                record.transaction_id, record.sequence
            ));
            discarded.push((index, record.clone()));
            continue;
        }

        if poisoned.contains(&record.transaction_id) {
            discarded.push((index, record.clone()));
            if matches!(record.kind, RecordKind::Commit) {
                discard_pending(record.transaction_id, &mut pending, &mut discarded);
                closed.insert(record.transaction_id);
            }
            continue;
        }

        match &record.kind {
            RecordKind::Put { .. } | RecordKind::Delete { .. } => {
                pending
                    .entry(record.transaction_id)
                    .or_default()
                    .push((index, record.clone()));
            }
            RecordKind::Commit => {
                if let Some(changes) = pending.remove(&record.transaction_id) {
                    for (_, change) in changes {
                        apply_change(&mut state, change);
                    }
                }
                committed_transactions.push(record.transaction_id);
                closed.insert(record.transaction_id);
            }
        }
    }

    for (transaction_id, transaction_records) in pending {
        if !poisoned.contains(&transaction_id) {
            violations.push(format!(
                "incomplete transaction {transaction_id}: no commit marker"
            ));
        }
        discarded.extend(transaction_records);
    }

    discarded.sort_by_key(|(index, _)| *index);
    Recovery {
        state,
        committed_transactions,
        discarded_records: discarded.into_iter().map(|(_, record)| record).collect(),
        violations,
        durability_violations: Vec::new(),
    }
}

fn apply_change(state: &mut BTreeMap<String, String>, record: WalRecord) {
    match record.kind {
        RecordKind::Put { key, value } => {
            state.insert(key, value);
        }
        RecordKind::Delete { key } => {
            state.remove(&key);
        }
        RecordKind::Commit => unreachable!("commit markers are not stored as changes"),
    }
}

fn discard_pending(
    transaction_id: u64,
    pending: &mut BTreeMap<u64, Vec<(usize, WalRecord)>>,
    discarded: &mut Vec<(usize, WalRecord)>,
) {
    if let Some(records) = pending.remove(&transaction_id) {
        discarded.extend(records);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(transaction_id: u64, sequence: u64, key: &str, value: &str) -> WalRecord {
        WalRecord::new(
            transaction_id,
            sequence,
            RecordKind::Put {
                key: key.into(),
                value: value.into(),
            },
        )
    }

    fn commit(transaction_id: u64, sequence: u64) -> WalRecord {
        WalRecord::new(transaction_id, sequence, RecordKind::Commit)
    }

    #[test]
    fn commits_interleaved_transactions_atomically_and_discards_incomplete_tail() {
        let records = vec![
            put(1, 1, "a", "first"),
            put(2, 2, "b", "pending"),
            commit(1, 3),
            put(2, 4, "c", "also pending"),
        ];

        let recovery = recover(&records);
        assert_eq!(recovery.state.get("a").map(String::as_str), Some("first"));
        assert!(!recovery.state.contains_key("b"));
        assert_eq!(recovery.committed_transactions, vec![1]);
        assert_eq!(
            recovery.discarded_records,
            records[1..2]
                .iter()
                .chain(&records[3..])
                .cloned()
                .collect::<Vec<_>>()
        );
        assert!(recovery
            .violations
            .iter()
            .any(|v| v.contains("incomplete transaction 2")));
    }

    #[test]
    fn corrupt_record_poisons_its_transaction_without_blocking_another_commit() {
        let mut corrupt = put(1, 1, "unsafe", "partial");
        corrupt.checksum ^= 0x1;
        let records = vec![
            corrupt.clone(),
            commit(1, 2),
            put(2, 3, "safe", "ok"),
            commit(2, 4),
        ];

        let recovery = recover(&records);
        assert_eq!(recovery.state.get("safe").map(String::as_str), Some("ok"));
        assert!(!recovery.state.contains_key("unsafe"));
        assert_eq!(recovery.committed_transactions, vec![2]);
        assert!(recovery.discarded_records.contains(&corrupt));
        assert!(recovery.discarded_records.contains(&records[1]));
        assert!(recovery
            .violations
            .iter()
            .any(|v| v.contains("checksum mismatch")));
    }

    #[test]
    fn sequence_gap_and_reordered_record_are_reported_and_discarded() {
        let records = vec![
            put(1, 1, "a", "one"),
            commit(1, 3),
            put(2, 2, "b", "backwards"),
            commit(2, 4),
        ];

        let recovery = recover(&records);
        assert!(recovery.state.is_empty());
        assert!(recovery.committed_transactions.is_empty());
        assert_eq!(recovery.discarded_records.len(), records.len());
        assert_eq!(
            recovery
                .violations
                .iter()
                .filter(|v| v.contains("sequence ordering violation"))
                .count(),
            2
        );
    }

    #[test]
    fn valid_commit_can_delete_previously_committed_state() {
        let records = vec![
            put(1, 1, "key", "value"),
            commit(1, 2),
            WalRecord::new(2, 3, RecordKind::Delete { key: "key".into() }),
            commit(2, 4),
        ];
        assert!(!recover(&records).state.contains_key("key"));
    }
}
