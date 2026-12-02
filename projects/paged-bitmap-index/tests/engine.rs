use paged_bitmap_index::{BitmapIndex, CodecError, MutableBitmapIndex};
use std::collections::BTreeSet;

#[test]
fn mixed_operations_match_ordered_set_oracle() {
    let a_values: Vec<u32> = (0..30_000)
        .filter(|v| v % 7 == 0 || (20_000..24_000).contains(v))
        .collect();
    let b_values: Vec<u32> = (0..30_000)
        .filter(|v| v % 11 == 0 || (22_000..26_000).contains(v))
        .collect();
    let a = BitmapIndex::new(a_values.clone());
    let b = BitmapIndex::new(b_values.clone());
    let aa: BTreeSet<_> = a_values.into_iter().collect();
    let bb: BTreeSet<_> = b_values.into_iter().collect();
    assert_eq!(
        a.union(&b).to_vec(),
        aa.union(&bb).copied().collect::<Vec<_>>()
    );
    assert_eq!(
        a.intersection(&b).to_vec(),
        aa.intersection(&bb).copied().collect::<Vec<_>>()
    );
    assert_eq!(
        a.difference(&b).to_vec(),
        aa.difference(&bb).copied().collect::<Vec<_>>()
    );
    assert_eq!(
        a.range(19_999, 24_001).to_vec(),
        aa.range(19_999..24_001).copied().collect::<Vec<_>>()
    );
}

#[test]
fn pages_round_trip_and_diagnose_corruption_and_limits() {
    let index =
        BitmapIndex::new((0..200_000).filter(|v| v % 3 == 0 || (50_000..60_000).contains(v)));
    let bytes = index.encode_pages(16_384).unwrap();
    assert_eq!(
        BitmapIndex::decode_pages(&bytes, bytes.len()).unwrap(),
        index
    );
    assert_eq!(
        BitmapIndex::decode_pages(&bytes, bytes.len() - 1),
        Err(CodecError::LimitExceeded)
    );
    let mut corrupt = bytes.clone();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0x80;
    assert!(matches!(
        BitmapIndex::decode_pages(&corrupt, corrupt.len()),
        Err(CodecError::ChecksumMismatch { .. })
    ));
    assert_eq!(
        BitmapIndex::decode_pages(&bytes[..bytes.len() - 1], bytes.len()),
        Err(CodecError::Truncated)
    );
}

#[test]
fn mutation_is_capacity_checked_and_snapshots_are_stable() {
    let mutable = MutableBitmapIndex::new(2);
    assert!(mutable.insert(7).unwrap());
    assert!(mutable.insert(u32::MAX).unwrap());
    let old = mutable.snapshot();
    assert!(mutable.insert(8).is_err());
    assert_eq!(old.index().to_vec(), vec![7, u32::MAX]);
    assert!(mutable.remove(7).unwrap());
    assert_eq!(old.index().to_vec(), vec![7, u32::MAX]);
    assert_eq!(mutable.snapshot().index().to_vec(), vec![u32::MAX]);
}
