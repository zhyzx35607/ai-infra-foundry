use std::{path::Path, process::Command};

#[test]
fn fixture_cli_report_is_stable_and_accounts_for_layout_and_retention() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/service_future.json");
    let output = Command::new(env!("CARGO_BIN_EXE_future-size"))
        .arg(&fixture)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["states"][0]["id"], "after_connect");
    assert_eq!(report["states"][0]["size_bytes"], serde_json::Value::Null);
    assert_eq!(report["states"][0]["unknown_fields"][0], "opaque");
    assert_eq!(report["states"][1]["id"], "start");
    assert_eq!(report["states"][1]["size_bytes"], 16);
    assert_eq!(report["retained_captures"][0]["field"], "buffer");
    assert_eq!(report["retained_captures"][0]["await_points"][0], "connect");
    assert!(report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["kind"] == "large_state" && f["state"] == "start"));
    let second = Command::new(env!("CARGO_BIN_EXE_future-size"))
        .arg(&fixture)
        .output()
        .unwrap();
    assert_eq!(output.stdout, second.stdout);
}
