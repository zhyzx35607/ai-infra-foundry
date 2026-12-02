use std::io::Cursor;
use wal_recovery_engine::{
    encode_record, encode_transaction, recover, Limits, Operation, TailReason,
};

fn scan(bytes: &[u8]) -> wal_recovery_engine::RecoveryReport {
    recover(Cursor::new(bytes), Limits::default()).expect("in-memory scan")
}

#[test]
fn committed_operations_replay_in_order_and_torn_transaction_is_discarded() {
    let mut log = encode_transaction(
        1,
        &[
            Operation::Put(b"a".to_vec(), b"old".to_vec()),
            Operation::Put(b"a".to_vec(), b"new".to_vec()),
        ],
    );
    let boundary = log.len();
    let uncommitted = encode_record(4, 1, &[1, 1, 0, 0, 0, 1, 0, 0, 0, b"b"[0], b"x"[0]]);
    log.extend_from_slice(&uncommitted);
    let report = scan(&log);

    assert_eq!(report.valid_prefix_bytes, boundary as u64);
    assert_eq!(report.committed_transactions, 1);
    assert_eq!(value(&report, b"a"), Some(b"new".as_slice()));
    assert_eq!(value(&report, b"b"), None);
    assert!(matches!(
        report.discarded_tail_reason,
        TailReason::UncommittedTransaction
    ));
}

#[test]
fn truncated_header_and_payload_leave_boundary_at_previous_commit() {
    let committed = encode_transaction(1, &[Operation::Put(b"k".to_vec(), b"v".to_vec())]);
    let boundary = committed.len();

    let mut short_header = committed.clone();
    short_header.extend_from_slice(b"WAL");
    let report = scan(&short_header);
    assert_eq!(report.valid_prefix_bytes, boundary as u64);
    assert!(matches!(
        report.discarded_tail_reason,
        TailReason::TruncatedHeader
    ));

    let mut short_payload = committed;
    let mut operation_payload = vec![1, 1, 0, 0, 0, 7, 0, 0, 0, b'z'];
    operation_payload.extend_from_slice(b"payload");
    let mut next = encode_record(3, 1, &operation_payload);
    next.truncate(next.len() - 2);
    short_payload.extend_from_slice(&next);
    let report = scan(&short_payload);
    assert_eq!(report.valid_prefix_bytes, boundary as u64);
    assert!(matches!(
        report.discarded_tail_reason,
        TailReason::TruncatedPayload
    ));
    assert_eq!(value(&report, b"z"), None);
}

#[test]
fn checksum_corruption_and_sequence_gap_stop_at_verified_commit() {
    let committed = encode_transaction(1, &[Operation::Put(b"safe".to_vec(), b"yes".to_vec())]);
    let boundary = committed.len();

    let mut corrupt = committed.clone();
    let mut tail = encode_transaction(3, &[Operation::Put(b"bad".to_vec(), b"no".to_vec())]);
    let payload_offset = 24 + 9;
    tail[payload_offset] ^= 0x20;
    corrupt.extend_from_slice(&tail);
    let report = scan(&corrupt);
    assert_eq!(report.valid_prefix_bytes, boundary as u64);
    assert!(matches!(
        report.discarded_tail_reason,
        TailReason::ChecksumMismatch
    ));
    assert_eq!(value(&report, b"bad"), None);

    let mut gap = committed;
    gap.extend_from_slice(&encode_record(9, 2, &[]));
    let report = scan(&gap);
    assert_eq!(report.valid_prefix_bytes, boundary as u64);
    assert!(matches!(
        report.discarded_tail_reason,
        TailReason::SequenceGap
    ));
}

#[test]
fn replay_preserves_non_utf8_keys_and_values() {
    let log = encode_transaction(1, &[Operation::Put(vec![0xff], vec![0xfe, 0x00])]);
    let report = scan(&log);
    assert_eq!(value(&report, &[0xff]), Some(&[0xfe, 0x00][..]));
}

fn value<'a>(report: &'a wal_recovery_engine::RecoveryReport, key: &[u8]) -> Option<&'a [u8]> {
    report
        .state
        .iter()
        .find(|entry| entry.key == key)
        .map(|entry| entry.value.as_slice())
}

#[test]
fn byte_and_record_limits_bound_scanning() {
    let log = encode_transaction(1, &[Operation::Put(b"k".to_vec(), b"v".to_vec())]);
    let byte_limited = recover(
        Cursor::new(&log),
        Limits {
            max_bytes: 28,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(matches!(
        byte_limited.discarded_tail_reason,
        TailReason::ByteLimit
    ));
    assert!(byte_limited.state.is_empty());

    let record_limited = recover(
        Cursor::new(&log),
        Limits {
            max_records: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(matches!(
        record_limited.discarded_tail_reason,
        TailReason::RecordLimit
    ));
    assert!(record_limited.state.is_empty());
}
