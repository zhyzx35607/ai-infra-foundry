use git_pack_auditor::{
    audit, build_delta_fixture, build_pack_fixture, build_ref_delta_fixture, Limits,
};
use sha1::{Digest, Sha1};

fn oid(kind: &str, data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(format!("{} {}\0", kind, data.len()).as_bytes());
    h.update(data);
    h.finalize().into()
}
fn hex(id: [u8; 20]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn resolves_graph_and_reports_unreachable_objects() {
    let blob = b"payload";
    let blob_id = oid("blob", blob);
    let mut tree = b"100644 file\0".to_vec();
    tree.extend_from_slice(&blob_id);
    let tree_id = oid("tree", &tree);
    let commit = format!("tree {}\nauthor A <a@b> 1 +0000\n\nmsg\n", hex(tree_id)).into_bytes();
    let commit_id = oid("commit", &commit);
    let pack = build_pack_fixture(&[(3, blob), (2, &tree), (1, &commit), (3, b"orphan")]);
    let result = audit(pack.as_slice(), None, &[hex(commit_id)], Limits::default()).unwrap();
    assert_eq!(result.reachable_objects, 3);
    assert!(result.missing_objects.is_empty());
    assert_eq!(result.unreachable_objects.len(), 1);
}

#[test]
fn rejects_truncation_and_corruption_with_offsets() {
    let pack = build_pack_fixture(&[(3, b"blob")]);
    assert!(audit(&pack[..pack.len() - 1], None, &[], Limits::default())
        .unwrap_err()
        .to_string()
        .contains("checksum"));
    let mut corrupt = pack;
    corrupt[12] ^= 1;
    assert!(audit(corrupt.as_slice(), None, &[], Limits::default())
        .unwrap_err()
        .to_string()
        .contains("checksum"));
}

#[test]
fn checks_inconsistent_index_offsets() {
    let pack = build_pack_fixture(&[(3, b"blob")]);
    let mut index = vec![0xff, b't', b'O', b'c'];
    index.extend_from_slice(&2u32.to_be_bytes());
    for i in 0..256 {
        index.extend_from_slice(&(u32::from(i == 255)).to_be_bytes());
    }
    index.extend_from_slice(&oid("blob", b"blob"));
    index.extend_from_slice(&[0; 4]);
    index.extend_from_slice(&0u32.to_be_bytes());
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let sum = Sha1::digest(&index);
    index.extend_from_slice(&sum);
    assert!(audit(pack.as_slice(), Some(&index), &[], Limits::default())
        .unwrap_err()
        .to_string()
        .contains("index consistency"));
}

#[test]
fn reports_missing_root_without_shelling_out() {
    let pack = build_pack_fixture(&[(3, b"blob")]);
    let result = audit(
        pack.as_slice(),
        None,
        &["1111111111111111111111111111111111111111".into()],
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        result.missing_objects,
        vec!["1111111111111111111111111111111111111111"]
    );
}

#[test]
fn resolves_offset_delta_and_checks_valid_v2_index() {
    let pack = build_delta_fixture(b"base text", b"base text plus");
    let result_id = oid("blob", b"base text plus");
    let mut index = vec![0xff, b't', b'O', b'c'];
    index.extend_from_slice(&2u32.to_be_bytes());
    let ids = [oid("blob", b"base text"), result_id];
    for bucket in 0..256 {
        index.extend_from_slice(
            &(ids.iter().filter(|id| id[0] <= bucket as u8).count() as u32).to_be_bytes(),
        );
    }
    let base_offset = 12u32;
    let mut cursor = 12;
    let first = pack[cursor];
    cursor += 1;
    while pack[cursor - 1] & 0x80 != 0 {
        cursor += 1;
    }
    let first_size = usize::from(first & 15);
    let mut decoder = flate2::Decompress::new(true);
    let mut inflated = vec![0; first_size];
    decoder
        .decompress(
            &pack[cursor..],
            &mut inflated,
            flate2::FlushDecompress::Finish,
        )
        .unwrap();
    let delta_offset = (cursor + decoder.total_in() as usize) as u32;
    let mut rows = vec![(ids[0], base_offset), (ids[1], delta_offset)];
    rows.sort_by_key(|row| row.0);
    for (id, _) in &rows {
        index.extend_from_slice(id);
    }
    index.extend_from_slice(&[0; 8]);
    for (_, offset) in &rows {
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let index_sum = Sha1::digest(&index);
    index.extend_from_slice(&index_sum);
    let result = audit(
        pack.as_slice(),
        Some(&index),
        &[hex(result_id)],
        Limits::default(),
    )
    .unwrap();
    assert_eq!(result.reachable_objects, 1);
    assert_eq!(result.index.unwrap().version, 2);
}

#[test]
fn resolves_reference_delta_by_base_object_id() {
    let pack = build_ref_delta_fixture(b"base", b"base plus");
    let result_id = oid("blob", b"base plus");
    let result = audit(pack.as_slice(), None, &[hex(result_id)], Limits::default()).unwrap();
    assert_eq!(result.reachable_objects, 1);
    assert_eq!(result.objects[1].id, hex(result_id));
}
