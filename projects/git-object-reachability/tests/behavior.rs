use flate2::{write::ZlibEncoder, Compression};
use sha1::{Digest, Sha1};
use std::{fs, io::Write, path::Path};
fn put(dir: &Path, kind: &str, data: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(format!("{kind} {}\0", data.len()).as_bytes());
    h.update(data);
    let id = h
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let p = dir.join(&id[..2]);
    fs::create_dir_all(&p).unwrap();
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(format!("{kind} {}\0", data.len()).as_bytes())
        .unwrap();
    z.write_all(data).unwrap();
    fs::write(p.join(&id[2..]), z.finish().unwrap()).unwrap();
    id
}
#[test]
fn traverses_and_classifies_fixture() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    let blob = put(d, "blob", b"hello");
    let mut tree = Vec::new();
    tree.extend_from_slice(b"100644 file\0");
    let raw = Sha1::digest(b"blob 5\0hello");
    tree.extend_from_slice(&raw);
    let treeid = put(d, "tree", &tree);
    let commit = put(
        d,
        "commit",
        format!("tree {treeid}\nauthor A <a@b> 0 +0000\ncommitter A <a@b> 0 +0000\n\nmsg\n")
            .as_bytes(),
    );
    let orphan = put(d, "blob", b"orphan");
    let r = git_object_reachability::inspect(d, &[commit], &[], Default::default()).unwrap();
    let get = |id: &str| r.objects.iter().find(|o| o.id == id).unwrap();
    assert_eq!(get(&blob).classification, "reachable");
    assert_eq!(get(&treeid).classification, "reachable");
    assert_eq!(get(&orphan).classification, "unreachable");
}
#[test]
fn limit_failure_is_clear() {
    let t = tempfile::tempdir().unwrap();
    let id = put(t.path(), "blob", b"x");
    let e = git_object_reachability::inspect(
        t.path(),
        &[id],
        &[],
        git_object_reachability::Limits {
            max_objects: 0,
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(e.to_string().contains("object limit exceeded"));
}

#[test]
fn checked_in_fixture_reports_stable_reachability() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/miniature");
    let root = fs::read_to_string(fixture.join("roots.txt")).unwrap();
    let report = git_object_reachability::inspect(
        &fixture.join("objects"),
        &[root.trim().to_owned()],
        &[],
        Default::default(),
    )
    .unwrap();
    assert_eq!(report.objects.len(), 4);
    assert!(report
        .objects
        .windows(2)
        .all(|pair| pair[0].id < pair[1].id));
    let second = git_object_reachability::inspect(
        &fixture.join("objects"),
        &[root.trim().to_owned()],
        &[],
        Default::default(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&report).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
}

#[test]
fn missing_root_is_classified_with_root_attribution() {
    let t = tempfile::tempdir().unwrap();
    let root = "0000000000000000000000000000000000000000".to_owned();
    let report = git_object_reachability::inspect(
        t.path(),
        std::slice::from_ref(&root),
        &[],
        Default::default(),
    )
    .unwrap();
    let missing = report.objects.iter().find(|o| o.id == root).unwrap();
    assert_eq!(missing.classification, "missing");
    assert_eq!(missing.roots, vec![root]);
}

#[test]
fn parses_index_v2_ids_and_checks_its_checksum() {
    let id = [0x42u8; 20];
    let mut index = b"\xfftOc\0\0\0\x02".to_vec();
    for bucket in 0usize..256 {
        let count = u32::from((bucket as u8) >= id[0]);
        index.extend_from_slice(&count.to_be_bytes());
    }
    index.extend_from_slice(&id);
    index.extend_from_slice(&0u32.to_be_bytes()); // CRC
    index.extend_from_slice(&12u32.to_be_bytes()); // pack offset
    index.extend_from_slice(&[0; 20]); // pack checksum
    let checksum = Sha1::digest(&index);
    index.extend_from_slice(&checksum);
    assert_eq!(
        git_object_reachability::parse_index_ids(&index).unwrap(),
        vec![id.iter().map(|b| format!("{b:02x}")).collect::<String>()]
    );
    *index.last_mut().unwrap() ^= 1;
    assert!(git_object_reachability::parse_index_ids(&index)
        .unwrap_err()
        .to_string()
        .contains("checksum"));
}
