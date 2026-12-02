use git_pack_inspector::{build_fixture, inspect, FixtureEntry, FixtureKind, Limits};
use sha1::Digest;

fn item(kind: FixtureKind, data: &[u8]) -> FixtureEntry {
    FixtureEntry {
        kind,
        data: data.to_vec(),
        base_offset: None,
        base_id: Some([7; 20]),
    }
}

fn insert_delta(base_size: u8, value: &[u8]) -> Vec<u8> {
    let mut delta = vec![base_size, value.len() as u8, value.len() as u8];
    delta.extend_from_slice(value);
    delta
}

fn object_id(kind: &str, data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    let mut hash = Sha1::new();
    hash.update(format!("{kind} {}\0", data.len()).as_bytes());
    hash.update(data);
    hash.finalize().into()
}

fn index_for(pack: &[u8], ids_and_offsets: &[([u8; 20], u32)]) -> Vec<u8> {
    let mut rows = ids_and_offsets.to_vec();
    rows.sort_by_key(|row| row.0);
    let mut index = b"\xfftOc\0\0\0\x02".to_vec();
    for first_byte in 0..256 {
        let count = rows
            .iter()
            .filter(|row| usize::from(row.0[0]) <= first_byte)
            .count() as u32;
        index.extend_from_slice(&count.to_be_bytes());
    }
    for (id, _) in &rows {
        index.extend_from_slice(id);
    }
    index.extend(std::iter::repeat_n(0, rows.len() * 4));
    for (_, offset) in &rows {
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let checksum = sha1::Sha1::digest(&index);
    index.extend_from_slice(&checksum);
    index
}

#[test]
fn audits_object_kinds_and_delta_dependencies() {
    let pack = build_fixture(&[
        item(FixtureKind::Blob, b"base"),
        item(FixtureKind::RefDelta, b"delta"),
        item(FixtureKind::OfsDelta, b"more"),
    ]);
    let result = inspect(pack.as_slice(), None, Limits::default()).unwrap();
    assert_eq!(result.object_count, 3);
    assert_eq!(result.entries[0].object_type, "blob");
    assert_eq!(
        result.entries[1].reference.as_deref(),
        Some("0707070707070707070707070707070707070707")
    );
    assert!(result.entries[2].base_offset.is_some());
    assert!(result.pack_checksum_valid);
}

#[test]
fn rejects_bad_checksum_truncation_and_resource_excess() {
    let mut pack = build_fixture(&[item(FixtureKind::Blob, b"bounded")]);
    pack[20] ^= 1;
    assert!(inspect(pack.as_slice(), None, Limits::default())
        .unwrap_err()
        .to_string()
        .contains("checksum"));
    let pack = build_fixture(&[item(FixtureKind::Blob, b"bounded")]);
    let truncated = inspect(&pack[..pack.len() - 2], None, Limits::default())
        .unwrap_err()
        .to_string();
    assert!(truncated.contains("checksum mismatch"));
    let mut wrong_count = build_fixture(&[item(FixtureKind::Blob, b"bounded")]);
    wrong_count[11] = 2;
    let checksum = sha1::Sha1::digest(&wrong_count[..wrong_count.len() - 20]);
    wrong_count.truncate(wrong_count.len() - 20);
    wrong_count.extend_from_slice(&checksum);
    let structural_error = inspect(wrong_count.as_slice(), None, Limits::default())
        .unwrap_err()
        .to_string();
    assert!(!structural_error.is_empty());
    let limits = Limits {
        max_object_size: 2,
        ..Limits::default()
    };
    assert!(inspect(pack.as_slice(), None, limits)
        .unwrap_err()
        .to_string()
        .contains("max_object_size"));
}

#[test]
fn resolves_delta_chains_and_reports_missing_bases_and_depth() {
    let base = item(FixtureKind::Blob, b"base");
    let mut first = item(FixtureKind::OfsDelta, &insert_delta(4, b"next"));
    first.base_offset = Some(12);
    let mut second = item(FixtureKind::OfsDelta, &insert_delta(4, b"last"));
    // The second delta points at the first pack entry's following delta entry.
    second.base_offset = None;
    let pack = build_fixture(&[base, first, second]);
    let result = inspect(pack.as_slice(), None, Limits::default()).unwrap();
    assert_eq!(result.entries[1].chain_depth, Some(1));
    assert_eq!(result.entries[2].chain_depth, Some(2));
    assert!(result.entries[2].reconstruction_work.unwrap() > result.entries[0].declared_size);

    let limited = Limits {
        max_delta_depth: 1,
        ..Limits::default()
    };
    let result = inspect(pack.as_slice(), None, limited).unwrap();
    assert!(result
        .delta_diagnostics
        .iter()
        .any(|d| d.contains("maximum delta depth")));

    let mut missing = item(FixtureKind::RefDelta, &insert_delta(4, b"next"));
    missing.base_id = Some([0x77; 20]);
    let result = inspect(
        build_fixture(&[missing]).as_slice(),
        None,
        Limits::default(),
    )
    .unwrap();
    assert!(result
        .delta_diagnostics
        .iter()
        .any(|d| d.contains("missing delta base")));
}

#[test]
fn resolves_reference_delta_by_git_object_id() {
    let mut delta = item(FixtureKind::RefDelta, &insert_delta(4, b"next"));
    delta.base_id = Some(object_id("blob", b"base"));
    let result = inspect(
        build_fixture(&[item(FixtureKind::Blob, b"base"), delta]).as_slice(),
        None,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(result.entries[1].base_index, Some(0));
    assert_eq!(result.entries[1].chain_depth, Some(1));
    assert!(result.entries[1].object_id.is_some());
}

#[test]
fn reports_reference_cycles_from_indexed_ids() {
    let id_a = [0x11; 20];
    let id_b = [0x22; 20];
    let mut first = item(FixtureKind::RefDelta, &insert_delta(4, b"next"));
    first.base_id = Some(id_b);
    let mut second = item(FixtureKind::RefDelta, &insert_delta(4, b"last"));
    second.base_id = Some(id_a);
    let pack = build_fixture(&[first, second]);
    let offsets = inspect(pack.as_slice(), None, Limits::default())
        .unwrap()
        .entries;
    let index = index_for(
        &pack,
        &[
            (id_a, offsets[0].offset as u32),
            (id_b, offsets[1].offset as u32),
        ],
    );
    let result = inspect(pack.as_slice(), Some(&index), Limits::default()).unwrap();
    assert_eq!(result.entries[0].base_index, Some(1));
    assert_eq!(result.entries[1].base_index, Some(0));
    assert!(result
        .delta_diagnostics
        .iter()
        .any(|d| d.contains("delta cycle")));
}
