use std::io::Cursor;
use wasm_memory_snapshot_diff::{diff, read_snapshot, write_snapshot, Limits, DEFAULT_PAGE_SIZE};

fn snapshot(bytes: &[u8], page_size: u64) -> (wasm_memory_snapshot_diff::SnapshotHeader, Vec<u8>) {
    let mut encoded = Vec::new();
    let header = write_snapshot(
        &mut encoded,
        0,
        page_size,
        &mut Cursor::new(bytes),
        1_000_000,
    )
    .unwrap();
    let parsed = read_snapshot(&mut Cursor::new(encoded), &Limits::default()).unwrap();
    (header, parsed.bytes)
}
fn compare(old: &[u8], new: &[u8], gap: u64) -> wasm_memory_snapshot_diff::Diff {
    let (left, left_bytes) = snapshot(old, 4);
    let (right, right_bytes) = snapshot(new, 4);
    diff(
        &left,
        &mut left_bytes.as_slice(),
        &right,
        &mut right_bytes.as_slice(),
        &Limits {
            coalesce_gap: gap,
            block_size: 3,
            ..Limits::default()
        },
    )
    .unwrap()
}

#[test]
fn sparse_zeroing_growth_shrinkage_and_identical_match_reference_counts() {
    let mut old = vec![5; 12];
    let mut new = old.clone();
    new[1] = 0;
    new[3] = 7;
    new[10] = 0;
    new.push(9);
    let sparse = compare(&old, &new, 0);
    let reference_changed = old.iter().zip(&new).filter(|(a, b)| a != b).count() as u64;
    let reference_zeroed = old
        .iter()
        .zip(&new)
        .filter(|(a, b)| **a != 0 && **b == 0)
        .count() as u64;
    assert_eq!(sparse.changed_bytes, reference_changed);
    assert_eq!(sparse.zeroed_bytes, reference_zeroed);
    assert_eq!(sparse.growth_bytes, 1);
    assert_eq!(sparse.changed_ranges.len(), 3);
    assert_eq!(compare(&[1, 2, 3], &[1, 2], 0).shrinkage_bytes, 1);
    let same = compare(&old, &old, 0);
    assert_eq!(same.changed_bytes, 0);
    assert!(same.changed_ranges.is_empty());
    old.clear();
}

#[test]
fn changed_regions_coalesce_only_within_requested_gap() {
    let result = compare(&[1, 1, 1, 1], &[2, 1, 3, 4], 1);
    assert_eq!(result.changed_bytes, 3);
    assert_eq!(result.changed_ranges.len(), 1);
    assert_eq!(result.changed_ranges[0].length, 4);
}

#[test]
fn rejects_corrupt_payload_and_wrong_magic() {
    let (header, bytes) = snapshot(&[0, 1], DEFAULT_PAGE_SIZE);
    let mut encoded = Vec::new();
    write_snapshot(
        &mut encoded,
        0,
        DEFAULT_PAGE_SIZE,
        &mut Cursor::new(&bytes),
        10,
    )
    .unwrap();
    *encoded.last_mut().unwrap() ^= 1;
    assert!(read_snapshot(&mut Cursor::new(encoded), &Limits::default()).is_err());
    assert_eq!(header.declared_size, 2);
    assert!(read_snapshot(&mut Cursor::new(b"nope"), &Limits::default()).is_err());
}
