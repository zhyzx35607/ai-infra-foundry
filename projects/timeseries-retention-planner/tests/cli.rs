use serde_json::{json, Value};
use std::process::{Command, Output, Stdio};

fn run_cli(request: &Value) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_timeseries-retention-planner"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start planner CLI");
    serde_json::to_writer(child.stdin.as_mut().expect("child stdin"), request)
        .expect("write request JSON");
    child.stdin.take().expect("close child stdin");
    child.wait_with_output().expect("wait for planner CLI")
}

fn policy(name: &str, fine_retention: u64, late_data_seconds: u64) -> Value {
    json!({
        "name": name,
        "series": 3,
        "horizon_seconds": 600,
        "late_data_seconds": late_data_seconds,
        "tiers": [
            {
                "name": "raw",
                "resolution_seconds": 10,
                "retention_seconds": fine_retention,
                "aggregation": "raw",
                "bytes_per_sample": 16,
                "fixed_bytes_per_series": 8
            },
            {
                "name": "minute",
                "resolution_seconds": 60,
                "retention_seconds": 600,
                "aggregation": "mean",
                "bytes_per_sample": 8,
                "fixed_bytes_per_series": 4
            }
        ]
    })
}

fn parse_stdout(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("valid CLI JSON output")
}

#[test]
fn reports_aligned_and_unaligned_boundaries_and_late_data() {
    let aligned = parse_stdout(&run_cli(&policy("aligned", 60, 25)));
    let transition = &aligned["transitions"][0];
    assert_eq!(transition["boundary_seconds"], 60);
    assert!(transition["aligned"].as_bool().unwrap());
    assert_eq!(transition["late_data_seconds"], 25);
    assert!(aligned["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| { value.as_str().unwrap().contains("late data") }));

    let unaligned = parse_stdout(&run_cli(&policy("unaligned", 70, 0)));
    let transition = &unaligned["transitions"][0];
    assert_eq!(transition["boundary_seconds"], 70);
    assert!(!transition["aligned"].as_bool().unwrap());
    assert!(unaligned["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| { value.as_str().unwrap().contains("unaligned") }));
}

#[test]
fn rejects_invalid_tier_order_with_a_bounded_error() {
    let mut request = policy("invalid", 60, 0);
    request["tiers"][0]["resolution_seconds"] = json!(60);
    request["tiers"][1]["resolution_seconds"] = json!(10);

    let output = run_cli(&request);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
    assert!(stderr.contains("strictly increasing"));
    assert!(output.stdout.is_empty());
}

#[test]
fn comparison_preserves_policy_order_and_is_deterministic() {
    let request = json!({
        "scenarios": [
            policy("compact", 60, 15),
            policy("balanced", 120, 30),
            policy("long_raw", 300, 45)
        ]
    });
    let first_output = run_cli(&request);
    let second_output = run_cli(&request);
    assert!(first_output.status.success());
    assert_eq!(first_output.stdout, second_output.stdout);

    let plans: Value = serde_json::from_slice(&first_output.stdout).expect("valid comparison JSON");
    let names = plans
        .as_array()
        .expect("comparison returns an array")
        .iter()
        .map(|plan| plan["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["compact", "balanced", "long_raw"]);
}
