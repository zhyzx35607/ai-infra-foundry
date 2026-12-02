use git_packfile_analyzer::{build_fixture, inspect, FixtureEntry, FixtureKind, Limits};
use sha1::Digest;

#[test]
fn analyzes_committed_minimal_fixture_and_bounded_truncation() {
    let fixture = include_bytes!("../fixtures/minimal.pack");
    let report = inspect(&fixture[..], None, Limits::default()).unwrap();
    assert_eq!(report.analysis.max_depth, 0);
    assert_eq!(report.analysis.unresolved_references, 1);
    assert_eq!(report.analysis.objects.len(), 2);
    assert!(inspect(&fixture[..fixture.len() - 3], None, Limits::default()).is_err());
}

fn item(kind: FixtureKind, data: &[u8]) -> FixtureEntry {
    FixtureEntry {
        kind,
        data: data.to_vec(),
        base_offset: None,
        base_id: Some([7; 20]),
    }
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
