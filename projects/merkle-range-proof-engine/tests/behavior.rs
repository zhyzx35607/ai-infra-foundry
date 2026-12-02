use merkle_range_proof_engine::{verify_inclusion, verify_range, Builder, Error};

fn builder(records: &[&[u8]]) -> Builder {
    let mut builder = Builder::new(32, 128, 1024).unwrap();
    for record in records {
        builder.push(record).unwrap();
    }
    builder
}

#[test]
fn inclusion_and_range_proofs_reject_mutations() {
    let records = [b"zero".as_slice(), b"one", b"two", b"three", b"four"];
    let tree = builder(&records);
    let root = tree.finish();

    let mut inclusion = tree.inclusion_proof(3, records[3]).unwrap();
    assert!(verify_inclusion(&inclusion, &root).unwrap());
    inclusion.record = hex::encode(b"tampered");
    assert!(!verify_inclusion(&inclusion, &root).unwrap());
    inclusion = tree.inclusion_proof(3, records[3]).unwrap();
    inclusion.siblings[0] = "00".repeat(32);
    assert!(!verify_inclusion(&inclusion, &root).unwrap());

    let mut range = tree.range_proof(1, 4).unwrap();
    assert!(verify_range(&range, &root).unwrap());
    range.start = 2;
    assert!(!verify_range(&range, &root).unwrap());
}

#[test]
fn empty_and_limit_boundaries_are_explicit() {
    let empty = Builder::new(2, 8, 8).unwrap();
    assert_eq!(empty.finish().leaf_count, 0);
    assert!(matches!(empty.range_proof(0, 1), Err(Error::Invalid(_))));

    let mut bounded = Builder::new(1, 3, 3).unwrap();
    bounded.push(b"abc").unwrap();
    assert!(matches!(bounded.push(b"x"), Err(Error::Limit(_))));
    assert!(matches!(bounded.push(b"long"), Err(Error::Limit(_))));
}

#[test]
fn promoted_tail_and_exact_range_boundaries_verify() {
    let records = [b"a".as_slice(), b"b", b"c", b"d", b"e", b"f", b"g"];
    let tree = builder(&records);
    let root = tree.finish();
    for (start, end) in [(0, 1), (0, 7), (3, 7), (6, 7), (2, 5)] {
        assert!(verify_range(&tree.range_proof(start, end).unwrap(), &root).unwrap());
    }
}
