use std::process::Command;

#[test]
fn cli_text_and_json_outputs_are_deterministic() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/reverse_declaration.rs"
    );
    let binary = env!("CARGO_BIN_EXE_rust-drop-order-auditor");
    let text = Command::new(binary)
        .arg(fixture)
        .output()
        .expect("run text CLI");
    let json = Command::new(binary)
        .arg("--json")
        .arg(fixture)
        .output()
        .expect("run JSON CLI");
    let json_again = Command::new(binary)
        .arg("--format")
        .arg("json")
        .arg(fixture)
        .output()
        .expect("repeat JSON CLI");

    assert!(text.status.success());
    assert!(json.status.success());
    assert_eq!(json.stdout, json_again.stdout);
    let text_output = String::from_utf8(text.stdout).expect("text output is UTF-8");
    assert!(text_output.contains("second_guard"));
    assert!(text_output.contains("order 0"));
    let json_output = String::from_utf8(json.stdout).expect("JSON output is UTF-8");
    assert!(json_output.starts_with("{\n  \"file\": "));
    assert!(json_output.contains("\"exit_kind\": \"scope_exit\""));
    assert!(json_output.contains("\"confidence\": \"medium\""));
    assert!(json_output.contains("\"diagnostics\": []"));
}

#[test]
fn cli_reports_unsupported_syntax_diagnostics_in_text_and_json() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/unsupported_macro.rs"
    );
    let binary = env!("CARGO_BIN_EXE_rust-drop-order-auditor");
    let text = Command::new(binary)
        .arg(fixture)
        .output()
        .expect("run text CLI");
    let json = Command::new(binary)
        .arg("--json")
        .arg(fixture)
        .output()
        .expect("run JSON CLI");

    assert!(text.status.success());
    assert!(json.status.success());
    let stderr = String::from_utf8(text.stderr).expect("text diagnostics are UTF-8");
    assert!(stderr.contains(":3:") && stderr.contains("diagnostic: macro invocation"));
    let json_output = String::from_utf8(json.stdout).expect("JSON output is UTF-8");
    assert!(json_output.contains("\"line\": 3"));
    assert!(json_output.contains("macro invocation is not expanded or analyzed"));
}
