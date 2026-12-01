use std::process::Command;

fn binary() -> &'static str { env!("CARGO_BIN_EXE_schema-evolution") }

#[test]
fn cli_report_is_deterministic_and_contains_supported_nested_plan() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    let run = || Command::new(binary()).args([format!("{manifest}v1.json"), format!("{manifest}v2.json")]).output().unwrap();
    let first = run();
    let second = run();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["compatible_backward"], true);
    assert!(report["migration"].as_array().unwrap().iter().any(|step| step["path"] == "$.profile.active" && step["supported"] == true));
}

#[test]
fn cli_rejects_invalid_schema_with_error_status() {
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/");
    let output = Command::new(binary()).args([format!("{manifest}invalid.json"), format!("{manifest}v2.json")]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported"));
}
