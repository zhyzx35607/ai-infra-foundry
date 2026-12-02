use std::{fs, process::Command};
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_protobuf-wire-compat-auditor"))
}
#[test]
fn compatible_and_breaking_descriptor_sets() {
    let root = env!("CARGO_MANIFEST_DIR");
    let base = format!("{root}/fixtures/baseline.pb");
    let good = format!("{root}/fixtures/compatible.pb");
    let bad = format!("{root}/fixtures/breaking.pb");
    let out = cli()
        .args([&base, &good, "--fail-on-breaking"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        serde_json::json!([])
    );
    let out = cli()
        .args([&base, &bad, "--fail-on-breaking"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let findings: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(findings
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["code"] == "WIRE_TYPE_CHANGED"));
    assert!(findings
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["code"] == "REQUIRED_FIELD_ADDED"));
}
#[test]
fn rejects_truncated_descriptor() {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut p = std::env::temp_dir();
    p.push(format!("protobuf-invalid-{}.pb", std::process::id()));
    fs::write(&p, [0x0a, 0x05, 0x01]).unwrap();
    let out = cli()
        .arg(&p)
        .arg(format!("{root}/fixtures/baseline.pb"))
        .output()
        .unwrap();
    let _ = fs::remove_file(p);
    assert_eq!(out.status.code(), Some(1));
}
