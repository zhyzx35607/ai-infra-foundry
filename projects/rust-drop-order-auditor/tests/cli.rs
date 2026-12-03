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
    let text_again = Command::new(binary)
        .arg(fixture)
        .output()
        .expect("repeat text CLI");
    let json = Command::new(binary)
        .arg("--json")
        .arg(fixture)
        .output()
        .expect("run JSON CLI");
    let json_again = Command::new(binary)
        .arg("--json")
        .arg(fixture)
        .output()
        .expect("repeat JSON CLI");

    assert!(text.status.success());
    assert!(text_again.status.success());
    assert!(json.status.success());
    assert!(json_again.status.success());
    assert_eq!(text.stdout, text_again.stdout);
    assert_eq!(text.stderr, text_again.stderr);
    assert_eq!(json.stdout, json_again.stdout);
    let stderr = String::from_utf8(text.stderr).expect("text diagnostics are UTF-8");
    let line_three = stderr.find(":3:").expect("first diagnostic location");
    let line_four = stderr.find(":4:").expect("second diagnostic location");
    assert!(line_three < line_four);
    assert!(stderr.contains("diagnostic: macro invocation"));
    let json_output = String::from_utf8(json.stdout).expect("JSON output is UTF-8");
    let line_three = json_output
        .find("\"line\": 3")
        .expect("first JSON diagnostic location");
    let line_four = json_output
        .find("\"line\": 4")
        .expect("second JSON diagnostic location");
    assert!(line_three < line_four);
    assert!(json_output.contains("\"column\": 5"));
    assert!(json_output.contains("macro invocation is not expanded or analyzed"));
}
