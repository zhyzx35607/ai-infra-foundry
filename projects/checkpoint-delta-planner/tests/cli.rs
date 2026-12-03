use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos();
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".test-tmp-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).expect("create temporary test directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn project_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_checkpoint-delta-planner"))
        .args(args)
        .output()
        .expect("run checkpoint-delta-planner")
}

fn compare(base: &Path, target: &Path, output: &Path) -> Output {
    run(&[
        "compare",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        "--chunk-size",
        "4",
        "--compression-ratio",
        "0.5",
        "--storage-bandwidth",
        "1000000000",
        "--transfer-bandwidth",
        "2000000000",
        "--restore-bandwidth",
        "1000000000",
        "--output",
        output.to_str().unwrap(),
    ])
}

#[test]
fn delta_is_deterministic_and_verifies_reconstructed_hashes_and_totals() {
    let fixtures = project_path("fixtures");
    let base = fixtures.join("base/manifest.json");
    let target = fixtures.join("current/manifest.json");
    let scratch = TestDir::new();
    let delta_a = scratch.path().join("delta-a.json");
    let delta_b = scratch.path().join("delta-b.json");

    let first = compare(&base, &target, &delta_a);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = compare(&base, &target, &delta_b);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(fs::read(&delta_a).unwrap(), fs::read(&delta_b).unwrap());

    let delta: Value = serde_json::from_slice(&fs::read(&delta_a).unwrap()).unwrap();
    let summary = &delta["summary"];
    assert_eq!(summary["reused_bytes"].as_u64(), Some(6));
    assert_eq!(summary["changed_bytes"].as_u64(), Some(4));
    assert_eq!(summary["stored_bytes"].as_u64(), Some(2));
    assert_eq!(summary["transfer_payload_bytes"].as_u64(), Some(2));
    assert_eq!(summary["transfer_bytes"].as_u64(), Some(482));
    assert_eq!(summary["restore_bytes"].as_u64(), Some(10));
    assert_eq!(summary["estimated_transfer_ns"].as_u64(), Some(241));
    assert_eq!(
        delta["assumptions"]["transfer_bandwidth_bytes_per_s"].as_u64(),
        Some(2_000_000_000)
    );

    let chunks = delta["tensors"][0]["chunks"].as_array().unwrap();
    let chunk_rows: Vec<(u64, u64, &str)> = chunks
        .iter()
        .map(|chunk| {
            (
                chunk["target_offset"].as_u64().unwrap(),
                chunk["length"].as_u64().unwrap(),
                chunk["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        chunk_rows,
        vec![(0, 4, "reused"), (4, 4, "changed"), (8, 2, "reused")]
    );

    let verified = run(&[
        "verify",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        delta_a.to_str().unwrap(),
    ]);
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );

    let mut invalid_delta: Value = serde_json::from_slice(&fs::read(&delta_a).unwrap()).unwrap();
    invalid_delta["tensors"][0]["chunks"][0]["target_offset"] = 1.into();
    let invalid_delta_path = scratch.path().join("invalid-delta.json");
    fs::write(
        &invalid_delta_path,
        serde_json::to_vec(&invalid_delta).unwrap(),
    )
    .unwrap();
    let invalid = run(&[
        "verify",
        base.to_str().unwrap(),
        target.to_str().unwrap(),
        invalid_delta_path.to_str().unwrap(),
    ]);
    assert!(!invalid.status.success());

    let modified = scratch.path().join("modified-current");
    fs::create_dir(&modified).unwrap();
    fs::copy(&target, modified.join("manifest.json")).unwrap();
    fs::write(modified.join("weights.bin"), b"abcdVXYZij").unwrap();
    let tampered = run(&[
        "verify",
        base.to_str().unwrap(),
        modified.join("manifest.json").to_str().unwrap(),
        delta_a.to_str().unwrap(),
    ]);
    assert!(!tampered.status.success());
}

#[test]
fn compare_rejects_malformed_and_oversized_manifests() {
    let base = project_path("fixtures/base/manifest.json");
    let scratch = TestDir::new();
    let malformed = scratch.path().join("malformed.json");
    fs::write(&malformed, br#"{"snapshot_id":"bad","tensors":[}"#).unwrap();
    let malformed_result = compare(
        &base,
        &malformed,
        &scratch.path().join("malformed-delta.json"),
    );
    assert!(!malformed_result.status.success());
    assert!(!malformed_result.stderr.is_empty());

    let mut invalid_hash: Value =
        serde_json::from_slice(&fs::read(&base).unwrap()).expect("valid base fixture");
    invalid_hash["tensors"][0]["sha256"] = "🦀".repeat(16).into();
    let invalid_hash_path = scratch.path().join("invalid-hash.json");
    fs::write(
        &invalid_hash_path,
        serde_json::to_vec(&invalid_hash).unwrap(),
    )
    .unwrap();
    let invalid_hash_result = compare(
        &invalid_hash_path,
        &base,
        &scratch.path().join("invalid-hash-delta.json"),
    );
    assert!(!invalid_hash_result.status.success());
    assert!(String::from_utf8_lossy(&invalid_hash_result.stderr).contains("non-hexadecimal"));

    let oversized = scratch.path().join("oversized.json");
    let mut input = br#"{"snapshot_id":"large","tensors":[]}"#.to_vec();
    input.extend(std::iter::repeat_n(b' ', 17 * 1024 * 1024));
    fs::write(&oversized, input).unwrap();
    let oversized_result = compare(
        &base,
        &oversized,
        &scratch.path().join("oversized-delta.json"),
    );
    assert!(!oversized_result.status.success());
    assert!(!oversized_result.stderr.is_empty());
}
