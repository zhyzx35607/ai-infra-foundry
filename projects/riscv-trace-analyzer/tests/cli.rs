use std::process::Command;

fn fixture(name: &str) -> String {
    format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_riscv-trace-analyzer"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn supplied_trace_produces_deterministic_report_with_explicit_unsupported_count() {
    let path = fixture("reference.jsonl");
    let args = [path.as_str()];
    let first = run(&args);
    let second = run(&args);

    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["records"], 5);
    assert_eq!(report["valid_instructions"], 4);
    assert_eq!(report["unsupported_instructions"], 1);
    assert_eq!(
        report["instructions"][4]["unsupported"],
        "system_instruction_unsupported"
    );
    assert_eq!(
        report["control_flow"]["unique_branch_targets"],
        serde_json::json!([4116])
    );
}

#[test]
fn malformed_fixture_is_reported_without_stopping_cli() {
    let path = fixture("malformed.jsonl");
    let output = run(&[path.as_str()]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["records"], 5);
    assert_eq!(report["valid_instructions"], 1);
    assert_eq!(report["unsupported_instructions"], 1);
    let kinds: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|diagnostic| diagnostic["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        ["malformed_json", "word_out_of_range", "invalid_record"]
    );
}

#[test]
fn cli_model_options_change_reported_pipeline_estimate() {
    let path = fixture("reference.jsonl");
    let output = run(&[
        "--xlen",
        "32",
        "--pipeline-depth",
        "1",
        "--branch-penalty",
        "0",
        "--load-use-stalls",
        "3",
        path.as_str(),
    ]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["xlen"], "RV32I");
    assert_eq!(report["pipeline"]["cycles"], 7);
    assert_eq!(report["pipeline"]["load_use_stalls"], 3);
    assert_eq!(report["pipeline"]["control_stalls"], 0);
}
