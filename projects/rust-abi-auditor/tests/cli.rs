use std::{fs, process::Command};

fn fixture(name: &str, content: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-{name}.json",
        std::process::id()
    ));
    fs::write(&path, content).unwrap();
    path
}

#[test]
fn cli_distinguishes_compatible_and_breaking_inventory_changes() {
    let baseline = fixture(
        "baseline",
        r#"{"format":"json","exports":[{"name":"stable","visibility":"default"}]}"#,
    );
    let compatible = fixture(
        "compatible",
        r#"{"format":"json","exports":[{"name":"stable","visibility":"default"},{"name":"new","visibility":"default"}]}"#,
    );
    let breaking = fixture("breaking", r#"{"format":"json","exports":[]}"#);
    let binary = env!("CARGO_BIN_EXE_rust-abi-auditor");

    let compatible_run = Command::new(binary)
        .args(["compare"])
        .arg(&baseline)
        .arg(&compatible)
        .output()
        .unwrap();
    assert_eq!(compatible_run.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&compatible_run.stdout).contains("\"compatible\": true"));

    let breaking_run = Command::new(binary)
        .args(["compare"])
        .arg(&baseline)
        .arg(&breaking)
        .output()
        .unwrap();
    assert_eq!(breaking_run.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&breaking_run.stdout).contains("\"severity\":\"breaking\""));

    for path in [baseline, compatible, breaking] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn capture_normalizes_portable_inventory() {
    let input = fixture(
        "capture-input",
        r#"{"architecture":"x86_64","exports":[{"name":"api","visibility":"default","calling_convention":"C"}]}"#,
    );
    let output = std::env::temp_dir().join(format!(
        "rust-abi-auditor-{}-capture-output.json",
        std::process::id()
    ));
    let run = Command::new(env!("CARGO_BIN_EXE_rust-abi-auditor"))
        .args(["capture"])
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(0));
    let normalized = fs::read_to_string(&output).unwrap();
    assert!(normalized.contains("\"calling_convention\":\"C\""));
    assert!(normalized.contains("\"architecture\": \"x86_64\""));
    fs::remove_file(input).unwrap();
    fs::remove_file(output).unwrap();
}
