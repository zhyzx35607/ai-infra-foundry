use std::io::Write;
use std::process::{Command, Stdio};

fn run_cli(input: &[u8], args: &[&str]) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_columnar-planner"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn planner");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("write input");
    child.wait_with_output().expect("wait for planner")
}

#[test]
fn cli_reports_break_even_choices_and_deterministic_aggregate() {
    let output = run_cli(include_bytes!("../fixtures/break_even.json"), &["--pretty"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let columns = result["columns"].as_array().unwrap();
    assert_eq!(columns.len(), 4);
    assert_eq!(columns[0]["name"], "balanced_wide");
    assert_eq!(columns[0]["recommendation"], "dictionary");
    assert_eq!(columns[1]["name"], "high_cardinality");
    assert_eq!(columns[1]["recommendation"], "plain");
    assert_eq!(columns[2]["name"], "low_cardinality");
    assert_eq!(columns[2]["recommendation"], "dictionary");
    assert_eq!(columns[3]["recommendation"], "run_length");
    assert_eq!(columns[3]["estimated_runs"], 2.998);
    assert!(columns[3]["explanation"]
        .as_str()
        .unwrap()
        .contains("randomized_order_expectation"));
    assert_eq!(result["aggregate"]["recommendation"], "dictionary");
    assert_eq!(result["recommendations"]["balanced_wide"], "dictionary");
    assert_eq!(result["recommendations"]["high_cardinality"], "plain");
    assert_eq!(result["recommendations"]["low_cardinality"], "dictionary");
    assert_eq!(result["recommendations"]["skewed"], "run_length");
}

#[test]
fn cli_rejects_invalid_and_oversized_input() {
    let invalid = br#"{"columns":[{"name":"bad","row_count":10,"cardinality":1,"value_width_bytes":4,"null_fraction":1.0}]}"#;
    let output = run_cli(invalid, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cardinality"));

    let oversized = vec![b' '; 16 * 1024 * 1024 + 1];
    let output = run_cli(&oversized, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("16 MiB"));
}
