use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_otel-cardinality-budget"))
        .args(args)
        .output()
        .expect("CLI should start")
}

fn run_stdin(input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_otel-cardinality-budget"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("CLI should start");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .expect("write CLI input");
    child.wait_with_output().expect("CLI should finish")
}

#[test]
fn report_projects_reductions_and_is_deterministic() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/high-cardinality.json"
    );
    let args = ["--budget", "2", "--bucket-limit", "1", fixture];
    let first = run(&args);
    let second = run(&args);

    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    let report: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["series_count"], 3);
    assert_eq!(report["budget_exceeded"], true);

    let customer = report["contributors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|contributor| contributor["attribute"] == "customer.id")
        .unwrap();
    assert_eq!(customer["series_without_attribute"], 1);
    assert_eq!(customer["reduction_without_attribute"], 2);
    assert_eq!(customer["series_after_bucketing"], 2);
    assert_eq!(customer["reduction_after_bucketing"], 1);
}

#[test]
fn filters_and_input_errors_are_reported() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/high-cardinality.json"
    );
    let filtered = run(&["--include-datapoint", "http.route", fixture]);
    assert!(filtered.status.success());
    let report: Value = serde_json::from_slice(&filtered.stdout).unwrap();
    assert_eq!(report["series_count"], 1);
    assert!(report["contributors"]
        .as_array()
        .unwrap()
        .iter()
        .all(|contributor| contributor["attribute"] != "customer.id"));

    let malformed =
        run_stdin(br#"{"resourceMetrics":[{"scopeMetrics":[{"metrics":[{"name":"requests"}]}]}]}"#);
    assert_eq!(malformed.status.code(), Some(2));
    let malformed_report: Value = serde_json::from_slice(&malformed.stdout).unwrap();
    assert_eq!(malformed_report["ok"], false);
    assert_eq!(malformed_report["error"]["kind"], "parse");
    assert!(malformed_report["error"]["message"]
        .as_str()
        .unwrap()
        .contains("invalid OTLP metrics structure"));

    let oversized = run(&["--max-bytes", "8", fixture]);
    assert_eq!(oversized.status.code(), Some(2));
    let oversized_report: Value = serde_json::from_slice(&oversized.stdout).unwrap();
    assert_eq!(oversized_report["ok"], false);
    assert_eq!(oversized_report["error"]["kind"], "input");
}
