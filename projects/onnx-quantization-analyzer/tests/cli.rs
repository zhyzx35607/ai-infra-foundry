use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn fixture() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/synthetic.json");
    std::fs::read_to_string(path).unwrap()
}

fn run(input: Option<&str>) -> (String, String, bool) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_onnx-quantization-analyzer"));
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.success(),
    )
}

#[test]
fn fixture_cli_is_deterministic_and_matches_uniform_noise_estimate() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/synthetic.json");
    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_onnx-quantization-analyzer"))
            .arg(&path)
            .output()
            .unwrap()
    };
    let first = invoke();
    let second = invoke();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    let tensor = &report["comparisons"][0]["tensors"][0];
    assert_eq!(tensor["tensor"], "hidden");
    let expected = (2.0_f64 / 254.0).powi(2) / 12.0;
    let actual = tensor["mse"].as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-15, "{actual} != {expected}");
    assert_eq!(report["comparisons"][0]["nodes"][0]["node"], "relu");
}

#[test]
fn unsupported_operator_is_reported_and_malformed_bounds_fail() {
    let unknown = fixture().replace("Relu", "MysteryOp");
    let (stdout, stderr, success) = run(Some(&unknown));
    assert!(success, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        report["comparisons"][0]["unsupported_operators"][0],
        "MysteryOp"
    );

    let malformed = fixture().replace("\"max\": 1.0", "\"max\": -1.0");
    let (_, stderr, success) = run(Some(&malformed));
    assert!(!success);
    assert!(stderr.contains("calibration bounds"), "{stderr}");
}
