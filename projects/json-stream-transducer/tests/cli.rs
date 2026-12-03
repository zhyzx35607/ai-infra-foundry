use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run_project(path: &str, input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_json-stream-transducer"))
        .args(["project", "--path", path])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start projection CLI");
    let write_result = child
        .stdin
        .take()
        .expect("projection stdin")
        .write_all(input);
    if let Err(error) = write_result {
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe,
            "write projection input"
        );
    }
    child.wait_with_output().expect("wait for projection CLI")
}

#[test]
fn project_emits_json_lines_with_escaped_values() {
    let input = br#"{"items":[{"id":"line\nbreak"},{"id":7},{"skip":true}]}"#;
    let output = run_project("$.items[*].id", input);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("JSON Lines are UTF-8"),
        "{\"path\":\"$.items[*].id\",\"value\":\"line\\nbreak\"}\n{\"path\":\"$.items[*].id\",\"value\":7}\n"
    );
}

#[test]
fn project_rejects_recursive_descent_and_filter_syntax() {
    for path in ["$..id", "$.items[?(@.active)].id"] {
        let output = run_project(path, b"{}");
        assert!(!output.status.success(), "path {path:?} was accepted");
        assert!(!output.stderr.is_empty(), "path {path:?} had no diagnostic");
    }
}

#[test]
fn project_compacts_multiline_subtrees_and_preserves_duplicate_members() {
    let input = b"{\"target\": {\n \"x\": 1,\n \"x\": 2\n}}";
    let output = run_project("$.target", input);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("JSON Lines are UTF-8"),
        "{\"path\":\"$.target\",\"value\":{\"x\":1,\"x\":2}}\n"
    );
}

#[test]
fn verify_reports_reference_equivalence_and_stream_metrics() {
    let output = Command::new(env!("CARGO_BIN_EXE_json-stream-transducer"))
        .args([
            "verify",
            "--seed",
            "731",
            "--cases",
            "8",
            "--max-chunk-bytes",
            "3",
        ])
        .output()
        .expect("start verification CLI");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8(output.stdout).expect("verification report is UTF-8");
    let compact: String = report
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    assert!(compact.contains("\"bytes_consumed\":"), "{report}");
    assert!(compact.contains("\"peak_buffered_input\":"), "{report}");
    assert!(compact.contains("\"emitted_bytes\":"), "{report}");
    assert!(compact.contains("\"oracle_equivalent\":true"), "{report}");
}
