use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

fn calibrate(input: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aqcal"))
        .args(["calibrate", "--input"])
        .arg(fixture(input))
        .args(["--bits", "8", "--scheme", "minmax"])
        .output()
        .expect("run aqcal")
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    })
}

#[test]
fn calibration_report_is_stable_and_contains_quality_evidence() {
    let first = calibrate("activations-v1.jsonl");
    let second = calibrate("activations-v1.jsonl");
    assert!(
        first.status.success(),
        "calibration failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        first.stdout, second.stdout,
        "CLI output must be byte-stable"
    );

    let report: Value = serde_json::from_slice(&first.stdout).expect("stable JSON report");
    assert_eq!(report["bits"], 8);
    assert!(report["groups"].is_array());
    let scales = report["groups"]
        .as_array()
        .expect("channel groups")
        .iter()
        .map(|group| group["scale"].as_f64().expect("scale"))
        .collect::<Vec<_>>();
    let expected = [
        0.000_980_392_186_080_708_2,
        0.011_764_705_882_352_941,
        0.003_921_568_627_450_98,
        0.035_294_117_647_058_82,
    ];
    assert!(scales
        .iter()
        .zip(expected)
        .all(|(actual, expected)| { (actual - expected).abs() < 1e-15 }));
    let metrics = report["metrics"].as_object().expect("metrics object");
    for field in [
        "saturation_rate",
        "mae",
        "mse",
        "cosine_similarity",
        "memory_savings_ratio",
    ] {
        assert!(metrics.contains_key(field), "missing metric {field}");
    }

    // The compact hash covers the full serialized report, including scales and zero-points.
    const EXPECTED_FNV1A64: u64 = 4_800_383_642_058_179_032;
    assert_eq!(fnv1a64(&first.stdout), EXPECTED_FNV1A64);

    let comparison = Command::new(env!("CARGO_BIN_EXE_aqcal"))
        .args(["compare", "--input"])
        .arg(fixture("activations-v1.jsonl"))
        .args(["--bits", "8"])
        .output()
        .expect("run aqcal compare");
    assert!(comparison.status.success());
    let comparison: Value = serde_json::from_slice(&comparison.stdout).expect("comparison JSON");
    assert_eq!(
        comparison["reports"].as_array().map(Vec::len),
        Some(5),
        "compare should evaluate every supported method"
    );
}

#[test]
fn malformed_shape_is_rejected() {
    let result = calibrate("malformed-shape-v1.jsonl");
    assert!(!result.status.success(), "shape/value mismatch must fail");
    assert!(
        result.stdout.is_empty(),
        "invalid input must not emit a report"
    );
    assert!(
        !result.stderr.is_empty(),
        "invalid input should explain the failure"
    );
}

#[test]
fn histogram_jsonl_uses_approximate_metrics() {
    let output = calibrate("histogram-v1.jsonl");
    assert!(
        output.status.success(),
        "histogram calibration failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("histogram report JSON");
    assert_eq!(report["approximate_metrics"], true);
    let groups = report["groups"].as_array().expect("histogram groups");
    assert_eq!(groups.len(), 4);
    let observed: u64 = groups
        .iter()
        .map(|group| group["samples"].as_u64().expect("group sample count"))
        .sum();
    assert_eq!(observed, 12, "both histogram records must be merged");
}
