use multipart_upload_reconciler::{reconcile, Action, Manifest, ManifestPart, RemotePart, RemoteUpload};

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
fn manifest() -> Manifest { Manifest { bucket: "b".into(), key: "k".into(), upload_id: "u1".into(), created_at: 10, parts: vec![ManifestPart { number: 1, size: 5, checksum: A.into() }, ManifestPart { number: 2, size: 8, checksum: B.into() }] } }
fn upload(id: &str, timestamp: u64, parts: Vec<RemotePart>) -> RemoteUpload { RemoteUpload { bucket: "b".into(), key: "k".into(), upload_id: id.into(), initiated_at: timestamp, parts } }
fn part(number: u32, checksum: &str) -> RemotePart { RemotePart { number, size: 5, checksum: checksum.into() } }

#[test]
fn plans_missing_parts_deterministically_and_reports_checksum_conflicts() {
    let m = manifest();
    let remote = vec![upload("u1", 10, vec![part(1, A)])];
    let first = reconcile(&m, &remote, 20).unwrap();
    let again = reconcile(&m, &remote, 20).unwrap();
    assert_eq!(first, again);
    assert!(matches!(first.actions[0].action, Action::ResumePart { number: 2, .. }));

    let conflict = reconcile(&m, &[upload("u1", 10, vec![part(1, B)])], 20).unwrap();
    assert_eq!(conflict.conflicts[0].code, "part_metadata_conflict");
    assert!(conflict.actions.iter().all(|a| !matches!(a.action, Action::ResumePart { number: 1, .. })));
}

#[test]
fn validates_duplicate_parts_and_stale_orphan_abort_safety() {
    let mut invalid = manifest();
    invalid.parts.push(invalid.parts[0].clone());
    assert!(reconcile(&invalid, &[], 100).unwrap_err().0.contains("duplicate part"));

    let m = manifest();
    let orphan = upload("orphan", 1, vec![]);
    assert!(matches!(reconcile(&m, &[orphan.clone()], 10).unwrap().actions[0].action, Action::AbortUpload { .. }));
    let unsafe_listing = vec![orphan.clone(), orphan];
    let plan = reconcile(&m, &unsafe_listing, 10).unwrap();
    assert!(plan.actions.is_empty());
    assert_eq!(plan.conflicts[0].code, "unsafe_abort_candidate");
}
