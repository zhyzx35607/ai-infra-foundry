use std::process::Command;

fn scan(path: &str) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_rust-async-backpressure-analyzer"))
        .arg(path)
        .output()
        .expect("run analyzer");
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).expect("valid report JSON")
}

#[test]
fn tracks_handle_bindings_and_reports_precise_queue_evidence() {
    let report = scan("tests/fixtures/unsafe.rs");
    let rules: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["rule"].as_str().unwrap())
        .collect();
    assert!(rules.contains(&"unbounded-channel"));
    assert!(rules.contains(&"unbounded-producer-loop"));
    assert!(rules.contains(&"ignored-send-result"));
    assert_eq!(
        rules.iter().filter(|r| **r == "unbounded-channel").count(),
        1
    );
    assert!(report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| !f["evidence"].as_array().unwrap().is_empty()));
}

#[test]
fn diagnoses_opaque_macro_flow() {
    let report = scan("tests/fixtures/unsupported.rs");
    assert!(report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["message"].as_str().unwrap().contains("opaque")));
}
