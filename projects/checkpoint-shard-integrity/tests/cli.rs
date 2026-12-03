use checkpoint_shard_integrity::{Assignment, Manifest, Shard, Tensor};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn temp_dir() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!("checkpoint-integrity-cli-{nonce}"));
    fs::create_dir_all(&path).expect("create fixture directory");
    path
}

fn run_cli(manifest_path: &std::path::Path, root: &std::path::Path) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_checkpoint-shard-integrity"))
        .arg("--manifest")
        .arg(manifest_path)
        .arg("--shard-root")
        .arg(root)
        .args(["--concurrency", "2", "--buffer-bytes", "16"])
        .output()
        .expect("run CLI");
    let status = output.status.code().expect("process exit code");
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report on stdout");
    (status, report)
}

#[test]
fn cli_reports_stable_findings_and_respects_read_limits_on_generated_shards() {
    let root = temp_dir();
    let bytes0 = b"abcdefgh";
    let bytes1 = b"ijklmnop";
    fs::write(root.join("part-0.bin"), bytes0).expect("write shard 0");
    fs::write(root.join("part-1.bin"), bytes1).expect("write shard 1");

    let manifest = Manifest {
        format_version: 1,
        shards: vec![
            Shard {
                id: "s0".into(),
                path: PathBuf::from("part-0.bin"),
                size_bytes: bytes0.len() as u64,
                sha256: digest(bytes0),
            },
            Shard {
                id: "s1".into(),
                path: PathBuf::from("part-1.bin"),
                size_bytes: bytes1.len() as u64,
                sha256: digest(bytes1),
            },
            Shard {
                id: "s2-missing".into(),
                path: PathBuf::from("missing.bin"),
                size_bytes: 4,
                sha256: digest(b"gone"),
            },
        ],
        tensors: vec![
            Tensor {
                name: "complete".into(),
                size_bytes: 8,
            },
            Tensor {
                name: "overlap".into(),
                size_bytes: 8,
            },
            Tensor {
                name: "gap".into(),
                size_bytes: 6,
            },
        ],
        assignments: vec![
            Assignment {
                tensor: "complete".into(),
                tensor_offset: 0,
                shard: "s0".into(),
                shard_offset: 0,
                length: 4,
                sha256: digest(b"abcd"),
            },
            Assignment {
                tensor: "complete".into(),
                tensor_offset: 4,
                shard: "s0".into(),
                shard_offset: 4,
                length: 4,
                sha256: digest(b"efgh"),
            },
            Assignment {
                tensor: "overlap".into(),
                tensor_offset: 0,
                shard: "s1".into(),
                shard_offset: 0,
                length: 5,
                sha256: digest(b"wrong"),
            },
            Assignment {
                tensor: "overlap".into(),
                tensor_offset: 4,
                shard: "s1".into(),
                shard_offset: 4,
                length: 4,
                sha256: digest(b"mnop"),
            },
            Assignment {
                tensor: "gap".into(),
                tensor_offset: 0,
                shard: "s0".into(),
                shard_offset: 0,
                length: 2,
                sha256: digest(b"ab"),
            },
            Assignment {
                tensor: "gap".into(),
                tensor_offset: 2,
                shard: "s0".into(),
                shard_offset: 7,
                length: 2,
                sha256: digest(b"gh"),
            },
        ],
    };
    let manifest_path = root.join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("serialize fixture manifest"),
    )
    .expect("write fixture manifest");

    let (status, first) = run_cli(&manifest_path, &root);
    let (second_status, second) = run_cli(&manifest_path, &root);
    assert_eq!(status, 1, "findings produce a nonzero audit status");
    assert_eq!(second_status, status);
    assert_eq!(first["coverage_findings"], second["coverage_findings"]);
    assert_eq!(
        first["verification_findings"],
        second["verification_findings"]
    );
    assert!(first["coverage_findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["code"] == "missing_coverage"));
    assert!(first["coverage_findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["code"] == "overlapping_assignment"));
    assert!(first["coverage_findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["code"] == "out_of_range"));
    assert!(first["verification_findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["code"] == "range_digest_mismatch"));
    assert!(first["verification_findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| finding["io_error_class"] == "missing"));
    assert!(
        first["summary"]["peak_concurrent_shard_workers"]
            .as_u64()
            .unwrap()
            <= 2
    );
    assert_eq!(first["summary"]["concurrency_limit"], 2);
    assert_eq!(first["summary"]["buffer_bytes_per_read"], 16);
    assert_eq!(first["summary"]["maximum_io_buffer_bytes"], 32);

    fs::remove_dir_all(root).expect("remove fixture directory");
}
