use artifact_shard_integrity::{merkle_root, verify, Manifest, Shard};
use std::fs;
fn sha(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}
#[test]
fn validates_and_reports_shard_failures() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a"), b"alpha").unwrap();
    fs::write(d.path().join("b"), b"beta").unwrap();
    let manifest = format!(
        r#"{{"version":1,"shards":[{{"path":"a","length":5,"sha256":"{}"}},{{"path":"b","length":4,"sha256":"{}"}}]}}"#,
        sha(b"alpha"),
        sha(b"beta")
    );
    let m = Manifest::parse(manifest.as_bytes()).unwrap();
    let r = verify(&m, d.path());
    assert!(r.complete);
    assert_eq!(
        r.shards.iter().filter(|s| s.status == "verified").count(),
        2
    );
    fs::write(d.path().join("b"), b"bet").unwrap();
    let r = verify(&m, d.path());
    assert!(!r.complete);
    assert_eq!(r.shards[1].status, "mismatched");
    fs::remove_file(d.path().join("b")).unwrap();
    let r = verify(&m, d.path());
    assert_eq!(r.shards[1].status, "missing");
}
#[test]
fn rejects_traversal_and_malformed_manifest() {
    assert!(Manifest::parse(br#"{"version":1,"shards":[{"path":"../secret","length":0,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#).is_err());
    assert!(Manifest::parse(br#"{"version":2,"shards":[]}"#).is_err());
}
#[test]
fn aggregate_is_stable() {
    let s = vec![
        Shard {
            path: "a".into(),
            length: 5,
            sha256: sha(b"alpha"),
        },
        Shard {
            path: "b".into(),
            length: 4,
            sha256: sha(b"beta"),
        },
    ];
    assert_eq!(merkle_root(&s), merkle_root(&s));
    assert_ne!(merkle_root(&s), merkle_root(&s[..1]));
}
