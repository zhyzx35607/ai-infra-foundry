use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn chooses_platform_and_accounts_for_reuse_and_changes() {
    let report =
        oci_layer_delta::compare(&fixture("base"), &fixture("next"), "linux/amd64").unwrap();
    assert_eq!(report.platform.architecture, "amd64");
    assert_eq!(report.reusable_layers.len(), 1);
    assert!(report.base_unpacked_bytes > 0);
    assert_eq!(report.base_unpacked_bytes, 20_480);
    assert_eq!(report.target_unpacked_bytes, 20_480);
    assert_eq!(report.unpacked_size_delta_bytes, 0);
    assert_eq!(
        report.reused_layer_bytes,
        report.target_layer_bytes - report.estimated_transfer_bytes
    );
    assert!(report.deduplication_ratio > 0.0 && report.deduplication_ratio < 1.0);
    assert!(report
        .files
        .iter()
        .any(|f| f.path == "app/data.txt" && f.kind == "modified"));
    assert!(report
        .files
        .iter()
        .any(|f| f.path == "app/extra.txt" && f.kind == "added"));
    let first = serde_json::to_vec(&report).unwrap();
    let second = serde_json::to_vec(
        &oci_layer_delta::compare(&fixture("base"), &fixture("next"), "linux/amd64").unwrap(),
    )
    .unwrap();
    assert_eq!(first, second);
}

#[test]
fn rejects_missing_platform_and_corrupt_blob_digest() {
    assert!(oci_layer_delta::compare(&fixture("base"), &fixture("next"), "linux/ppc64le").is_err());
    let temp = std::env::temp_dir().join(format!("oci-layer-delta-corrupt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    copy_dir(&fixture("base"), &temp);
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(temp.join("index.json")).unwrap()).unwrap();
    let blob = index["manifests"][0]["digest"]
        .as_str()
        .unwrap()
        .split_once(':')
        .unwrap()
        .1;
    let path = temp.join("blobs/sha256").join(blob);
    std::fs::write(path, b"tampered manifest").unwrap();
    assert!(oci_layer_delta::compare(&temp, &fixture("next"), "linux/amd64").is_err());
    std::fs::remove_dir_all(temp).unwrap();
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to)
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}
