use std::fs;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};

use rdsync::{apply_delta_atomic, DecodeLimits, Delta, Signature};

const TABLE_LIMIT: usize = 1 << 20;

fn make_delta(basis: &[u8], target: &[u8], block_size: u32) -> (Signature, Delta) {
    let signature = Signature::build(Cursor::new(basis), block_size, TABLE_LIMIT).unwrap();
    let (delta, _) = Delta::create(&signature, target).unwrap();
    (signature, delta)
}

#[test]
fn signature_keeps_final_short_block_and_round_trips_changed_target() {
    let basis = b"abcdefghij";
    let signature = Signature::build(Cursor::new(basis), 4, TABLE_LIMIT).unwrap();

    assert_eq!(signature.block_count(), 3);
    assert_eq!(signature.block_len(0), Some(4));
    assert_eq!(signature.block_len(1), Some(4));
    assert_eq!(signature.block_len(2), Some(2));
    assert!(signature.estimated_memory_bytes() <= TABLE_LIMIT);
    assert!(Signature::build(Cursor::new(basis), 4, 1).is_err());

    let mut signature_wire = Vec::new();
    signature.write_to(&mut signature_wire).unwrap();
    let signature = Signature::read_from(Cursor::new(signature_wire), TABLE_LIMIT).unwrap();

    let target = b"!abcdefghij?";
    let (delta, _) = Delta::create(&signature, target).unwrap();
    let mut actual = Vec::new();
    delta.apply(&mut Cursor::new(basis), &mut actual).unwrap();
    assert_eq!(actual, target);
}

#[test]
fn matcher_handles_insert_delete_and_move_and_is_deterministic() {
    let basis = b"alpha|bravo|charlie|delta|echo";
    let target = b"prefix|charlie|alpha|echo|suffix";
    let (signature, first) = make_delta(basis, target, 5);
    let (second, _) = Delta::create(&signature, target).unwrap();

    let mut first_wire = Vec::new();
    first.write_to(&mut first_wire).unwrap();
    let mut second_wire = Vec::new();
    second.write_to(&mut second_wire).unwrap();
    assert_eq!(first_wire, second_wire);

    let mut actual = Vec::new();
    first.apply(&mut Cursor::new(basis), &mut actual).unwrap();
    assert_eq!(actual, target);
}

#[test]
fn weak_checksum_collision_is_confirmed_by_strong_hash() {
    // Both four-byte windows have the same rsync-style (a, b) checksum:
    // [10,10,10,10] and [11,8,11,10]. Their SHA-256 digests differ.
    let basis = [10, 10, 10, 10];
    let mut target = vec![11, 8, 11, 10];
    target.extend_from_slice(&basis);
    let signature = Signature::build(Cursor::new(basis), 4, TABLE_LIMIT).unwrap();
    let (delta, stats) = Delta::create(&signature, &target).unwrap();

    assert!(stats.weak_collisions > 0);
    let mut actual = Vec::new();
    delta.apply(&mut Cursor::new(basis), &mut actual).unwrap();
    assert_eq!(actual, target);
}

#[test]
fn decoder_rejects_corrupted_instruction_and_apply_rejects_wrong_basis() {
    let basis = b"the basis data has reusable blocks";
    let target = b"changed: the basis data has reusable blocks";
    let (_, delta) = make_delta(basis, target, 4);

    let mut wire = Vec::new();
    delta.write_to(&mut wire).unwrap();
    // The v1 header is 48 bytes; the first instruction opcode follows it.
    wire[48] = 0xfe;
    assert!(Delta::read_from(&wire[..], DecodeLimits::default()).is_err());

    // The target starts with a literal; changing its first byte keeps the
    // stream structurally valid but must fail the final target digest check.
    let mut changed_literal = Vec::new();
    delta.write_to(&mut changed_literal).unwrap();
    changed_literal[57] ^= 1;
    let corrupted = Delta::read_from(&changed_literal[..], DecodeLimits::default()).unwrap();
    let mut output = Vec::new();
    assert!(corrupted
        .apply(&mut Cursor::new(basis), &mut output)
        .is_err());

    let mut wrong_basis = basis.to_vec();
    wrong_basis[0] ^= 1;
    let mut output = Vec::new();
    assert!(delta
        .apply(&mut Cursor::new(wrong_basis), &mut output)
        .is_err());
}

#[test]
fn valid_literal_corruption_is_rejected_by_target_digest() {
    let basis = b"mostly unchanged basis";
    let target = b"prefix mostly unchanged basis";
    let (_, delta) = make_delta(basis, target, 5);
    let mut wire = Vec::new();
    delta.write_to(&mut wire).unwrap();
    assert_eq!(wire[48], 1, "first instruction should be a literal");
    wire[57] ^= 1; // literal payload starts after opcode and u64 length
    let decoded = Delta::read_from(&wire[..], DecodeLimits::default()).unwrap();
    let mut output = Vec::new();
    assert!(decoded.apply(&mut Cursor::new(basis), &mut output).is_err());
}

#[test]
fn atomic_apply_preserves_existing_target_when_basis_is_wrong() {
    static NEXT_ID: AtomicU64 = AtomicU64::new(0);
    let unique = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(format!("rdsync-atomic-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let basis_path = dir.join("basis");
    let delta_path = dir.join("delta");
    let output_path = dir.join("output");

    let basis = b"original basis bytes";
    let target = b"new target built from original basis";
    let (_, delta) = make_delta(basis, target, 4);
    fs::write(&basis_path, basis).unwrap();
    let mut wire = Vec::new();
    delta.write_to(&mut wire).unwrap();
    fs::write(&delta_path, wire).unwrap();
    fs::write(&output_path, b"keep this on failure").unwrap();
    fs::write(&basis_path, b"replacement basis").unwrap();

    let result = apply_delta_atomic(
        &basis_path,
        &delta_path,
        &output_path,
        DecodeLimits::default(),
    );
    assert!(result.is_err());
    assert_eq!(fs::read(&output_path).unwrap(), b"keep this on failure");

    fs::write(&basis_path, basis).unwrap();
    apply_delta_atomic(
        &basis_path,
        &delta_path,
        &output_path,
        DecodeLimits::default(),
    )
    .unwrap();
    assert_eq!(fs::read(&output_path).unwrap(), target);

    fs::remove_dir_all(dir).unwrap();
}
