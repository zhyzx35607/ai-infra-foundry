use std::process::Command;

#[test]
fn cli_analyzes_oci_layout_fixture() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
    let output = Command::new(env!("CARGO_BIN_EXE_oci-layer-forensics"))
        .arg(fixture)
        .output()
        .expect("run analyzer CLI");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["layers"].as_array().unwrap().len(), 2);
    assert_eq!(report["effective_files"][0]["path"], "etc/config");
}
