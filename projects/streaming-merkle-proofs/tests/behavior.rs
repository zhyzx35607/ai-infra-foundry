use std::io::Cursor;
use streaming_merkle_proofs::{build, build_proof, verify, MerkleError};

#[test]
fn empty_tree_and_odd_width_proofs_are_deterministic() {
    let empty = build(Cursor::new(b""), 10).unwrap();
    assert_eq!(empty.leaf_count, 0);
    let data = b"a\nb\nc\nd\ne\n";
    let root = build(Cursor::new(data), 10).unwrap();
    assert_eq!(root.leaf_count, 5);
    for i in 0..5 {
        let proof = build_proof(Cursor::new(data), i, 10).unwrap();
        assert!(verify(&proof, &root).unwrap());
    }
}

#[test]
fn tampering_limits_and_bad_depth_are_rejected() {
    let data = b"one\ntwo\nthree";
    let root = build(Cursor::new(data), 3).unwrap();
    let mut proof = build_proof(Cursor::new(data), 1, 3).unwrap();
    proof.leaf.replace_range(..2, "00");
    assert!(!verify(&proof, &root).unwrap());
    let mut too_deep = build_proof(Cursor::new(data), 0, 3).unwrap();
    too_deep.siblings.push("00".repeat(32));
    assert!(matches!(
        verify(&too_deep, &root),
        Err(MerkleError::Limit(_)) | Err(MerkleError::Invalid(_))
    ));
}
