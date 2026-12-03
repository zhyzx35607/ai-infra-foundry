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
    assert_eq!(report["comparisons"][0]["configuration"]["bits"], 8);
    let tensor = &report["comparisons"][0]["tensors"][0];
    assert_eq!(tensor["tensor"], "hidden");
    let expected = (2.0_f64 / 254.0).powi(2) / 12.0;
    let actual = tensor["mse"].as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-15, "{actual} != {expected}");
    assert_eq!(report["comparisons"][0]["nodes"][0]["node"], "relu");
    assert_eq!(
        report["comparisons"][0]["unsupported_operators"],
        serde_json::json!([])
    );
    let tensors = report["comparisons"][0]["tensors"].as_array().unwrap();
    let input_mse = tensors
        .iter()
        .find(|tensor| tensor["tensor"] == "input")
        .unwrap()["mse"]
        .as_f64()
        .unwrap();
    let hidden_mse = tensors
        .iter()
        .find(|tensor| tensor["tensor"] == "hidden")
        .unwrap()["mse"]
        .as_f64()
        .unwrap();
    let first_node = &report["comparisons"][0]["nodes"][0];
    assert!((first_node["input_mse"].as_f64().unwrap() - input_mse).abs() < 1e-15);
    assert!(
        (first_node["accumulated_mse"].as_f64().unwrap() - input_mse - hidden_mse).abs() < 1e-15
    );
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
    assert_eq!(
        report["comparisons"][0]["unsupported_operator_diagnostics"][0]["node"],
        "relu"
    );
    assert!(
        report["comparisons"][0]["unsupported_operator_diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("no supported error policy")
    );

    let malformed = fixture().replace("\"max\": 1.0", "\"max\": -1.0");
    let (_, stderr, success) = run(Some(&malformed));
    assert!(!success);
    assert!(stderr.contains("calibration range"), "{stderr}");

    let malformed_shape = fixture().replace("\"shape\": [4]", "\"shape\": [0]");
    let (_, stderr, success) = run(Some(&malformed_shape));
    assert!(!success);
    assert!(stderr.contains("zero or oversized dimension"), "{stderr}");
}

#[test]
fn component_cli_is_deterministic_and_histogram_error_is_analytic() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let graph = base.join("graph.json");
    let calibration = base.join("calibration.json");
    let candidates = base.join("candidates.json");
    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_onnx-quantization-analyzer"))
            .args([
                "--graph",
                graph.to_str().unwrap(),
                "--calibration",
                calibration.to_str().unwrap(),
                "--candidates",
                candidates.to_str().unwrap(),
            ])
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
    assert_eq!(report["comparisons"].as_array().unwrap().len(), 2);

    let histogram_path = base.join("histogram.json");
    let histogram = std::fs::read(histogram_path).unwrap();
    let (stdout, stderr, success) = run(Some(std::str::from_utf8(&histogram).unwrap()));
    assert!(success, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).unwrap();
    let estimate = &report["comparisons"][0]["tensors"][0];
    let expected = 1.0_f64 / 108.0;
    let actual = estimate["mse"].as_f64().unwrap();
    assert!((actual - expected).abs() < 1e-15, "{actual} != {expected}");
    assert_eq!(estimate["clipping_fraction"], 0.0);
}
