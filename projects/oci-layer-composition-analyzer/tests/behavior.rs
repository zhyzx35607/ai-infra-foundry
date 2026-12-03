use serde_json::Value;
use std::{
    fs,
    ops::Deref,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const BIN: &str = env!("CARGO_BIN_EXE_oci-layer-composition-analyzer");
static TEMP_ID: AtomicUsize = AtomicUsize::new(0);

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/shared")
}

fn run(layout: &Path, extra: &[&str]) -> std::process::Output {
    let mut args = vec!["--layout", layout.to_str().unwrap()];
    args.extend_from_slice(extra);
    Command::new(BIN).args(args).output().unwrap()
}

struct TempLayout(PathBuf);

impl Deref for TempLayout {
    type Target = Path;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for TempLayout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_copy() -> TempLayout {
    let id = TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!(".test-fixture-{}-{id}", std::process::id()));
    copy_tree(&fixture(), &root);
    TempLayout(root)
}

fn copy_tree(source: &Path, target: &Path) {
    fs::create_dir_all(target).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            fs::copy(entry.path(), destination).unwrap();
        }
    }
}

#[test]
fn reports_shared_bytes_and_comparison_deterministically() {
    let first = run(&fixture(), &["--compare", "alpha", "beta"]);
    let second = run(&fixture(), &["--compare", "alpha", "beta"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);

    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["fleet"]["total_referenced_bytes"], 310);
    assert_eq!(report["fleet"]["deduplicated_bytes"], 210);
    assert_eq!(report["fleet"]["duplicate_bytes"], 100);
    assert_eq!(report["images"][0]["unique_bytes"], 40);
    assert_eq!(report["images"][1]["unique_bytes"], 70);
    assert_eq!(
        report["layers"][0]["digest"],
        format!("sha256:{}", "a".repeat(64))
    );
    assert_eq!(report["layers"][0]["duplicate_bytes"], 100);
    assert_eq!(report["comparison"]["byte_delta"], 30);
    assert!(report["comparison"]["added"].as_array().unwrap().is_empty());
    assert!(report["comparison"]["removed"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        report["comparison"]["changed"][0]["from_digest"],
        format!("sha256:{}", "b".repeat(64))
    );
    assert_eq!(
        report["comparison"]["changed"][0]["to_digest"],
        format!("sha256:{}", "c".repeat(64))
    );
}

#[test]
fn rejects_manifest_digest_mismatch() {
    let layout = temp_copy();
    let index: Value =
        serde_json::from_slice(&fs::read(layout.join("index.json")).unwrap()).unwrap();
    let digest = index["manifests"][0]["digest"].as_str().unwrap();
    let blob = layout.join("blobs/sha256").join(&digest[7..]);
    let mut bytes = fs::read(&blob).unwrap();
    bytes[0] = b'['; // Keep descriptor size intact while invalidating the descriptor digest.
    fs::write(blob, bytes).unwrap();

    let output = run(&layout, &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("digest mismatch"));
}

#[test]
fn fails_before_reading_metadata_past_configured_limit() {
    let output = run(&fixture(), &["--max-metadata-bytes", "8"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("exceeds byte limit"));
}
