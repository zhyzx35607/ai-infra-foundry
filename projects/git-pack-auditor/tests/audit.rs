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

fn index_v2(pack: &[u8], objects: &[(&[u8], u32)]) -> Vec<u8> {
    let mut rows: Vec<_> = objects
        .iter()
        .map(|(data, offset)| (oid("blob", data), *offset))
        .collect();
    rows.sort_by_key(|row| row.0);
    let mut index = vec![0xff, b't', b'O', b'c'];
    index.extend_from_slice(&2u32.to_be_bytes());
    for bucket in 0..256 {
        index.extend_from_slice(
            &(rows.iter().filter(|(id, _)| id[0] <= bucket as u8).count() as u32).to_be_bytes(),
        );
    }
    for (id, _) in &rows {
        index.extend_from_slice(id);
    }
    for _ in &rows {
        index.extend_from_slice(&0u32.to_be_bytes());
    }
    for (_, offset) in &rows {
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let sum = Sha1::digest(&index);
    index.extend_from_slice(&sum);
    index
}

fn packed_offsets(pack: &[u8], count: usize) -> Vec<u32> {
    let mut offsets = Vec::new();
    let mut cursor = 12;
    for _ in 0..count {
        offsets.push(cursor as u32);
        let mut b = pack[cursor];
        cursor += 1;
        while b & 0x80 != 0 {
            b = pack[cursor];
            cursor += 1;
        }
        let mut decoder = flate2::Decompress::new(true);
        let mut output = vec![0; 1024];
        decoder
            .decompress(
                &pack[cursor..],
                &mut output,
                flate2::FlushDecompress::Finish,
            )
            .unwrap();
        cursor += decoder.total_in() as usize;
    }
    offsets
}

fn cli(pack: &std::path::Path, index: &std::path::Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_git-pack-auditor"))
        .args([
            "audit",
            pack.to_str().unwrap(),
            "--index",
            index.to_str().unwrap(),
        ])
        .output()
        .unwrap()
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

#[test]
fn cli_accepts_valid_index_and_rejects_checksum_order_offset_and_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let pack = build_pack_fixture(&[(3, b"zeta"), (3, b"alpha")]);
    let offsets = packed_offsets(&pack, 2);
    let pack_path = dir.path().join("objects.pack");
    std::fs::write(&pack_path, &pack).unwrap();
    let valid = index_v2(&pack, &[(b"zeta", offsets[0]), (b"alpha", offsets[1])]);
    let index_path = dir.path().join("objects.idx");
    std::fs::write(&index_path, &valid).unwrap();
    let output = cli(&pack_path, &index_path);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("\"index_checksum_valid\":true"));

    let mut bad_checksum = valid.clone();
    let last = bad_checksum.len() - 1;
    bad_checksum[last] ^= 1;
    std::fs::write(&index_path, bad_checksum).unwrap();
    assert!(!cli(&pack_path, &index_path).status.success());

    let mut bad_order = valid.clone();
    let names = 8 + 1024;
    for i in 0..20 {
        bad_order.swap(names + i, names + 20 + i);
    }
    let sum_at = bad_order.len() - 20;
    let sum = Sha1::digest(&bad_order[..sum_at]);
    bad_order[sum_at..].copy_from_slice(&sum);
    std::fs::write(&index_path, bad_order).unwrap();
    assert!(String::from_utf8_lossy(&cli(&pack_path, &index_path).stderr).contains("not sorted"));

    let mut bad_offset = valid.clone();
    let offset_table = 8 + 1024 + 2 * 20 + 2 * 4;
    bad_offset[offset_table..offset_table + 4].copy_from_slice(&999u32.to_be_bytes());
    let sum_at = bad_offset.len() - 20;
    let sum = Sha1::digest(&bad_offset[..sum_at]);
    bad_offset[sum_at..].copy_from_slice(&sum);
    std::fs::write(&index_path, bad_offset).unwrap();
    assert!(
        String::from_utf8_lossy(&cli(&pack_path, &index_path).stderr).contains("index consistency")
    );

    std::fs::write(&index_path, &valid[..valid.len() - 3]).unwrap();
    assert!(!cli(&pack_path, &index_path).status.success());
}

#[test]
fn reports_duplicate_ids_in_inventory() {
    let pack = build_pack_fixture(&[(3, b"same"), (3, b"same")]);
    let result = audit(pack.as_slice(), None, &[], Limits::default()).unwrap();
    assert_eq!(result.duplicate_objects, vec![hex(oid("blob", b"same"))]);
}

#[test]
fn accepts_v1_index_and_reads_bounded_root_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let pack = build_pack_fixture(&[(3, b"manifest root")]);
    let id = oid("blob", b"manifest root");
    let mut index = Vec::new();
    for bucket in 0..256 {
        index.extend_from_slice(&u32::from(id[0] <= bucket as u8).to_be_bytes());
    }
    index.extend_from_slice(&id);
    index.extend_from_slice(&12u32.to_be_bytes());
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let sum = Sha1::digest(&index);
    index.extend_from_slice(&sum);
    let pack_path = dir.path().join("objects.pack");
    let index_path = dir.path().join("objects.idx");
    let roots_path = dir.path().join("roots.txt");
    std::fs::write(&pack_path, &pack).unwrap();
    std::fs::write(&index_path, index).unwrap();
    std::fs::write(&roots_path, format!("{}\n", hex(id))).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_git-pack-auditor"))
        .args([
            "audit",
            pack_path.to_str().unwrap(),
            "--index",
            index_path.to_str().unwrap(),
            "--roots-file",
            roots_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["index"]["version"], 1);
    assert_eq!(report["reachable_objects"], 1);
}
