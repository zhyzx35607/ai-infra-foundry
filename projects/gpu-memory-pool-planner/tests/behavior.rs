use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

fn example_paths() -> (PathBuf, PathBuf) {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    (
        project.join("examples/fragmentation.json"),
        project.join("examples/fragmentation-config.json"),
    )
}

fn run_example() -> Output {
    let (trace, config) = example_paths();
    Command::new(env!("CARGO_BIN_EXE_gpu-memory-pool-planner"))
        .arg(trace)
        .arg(config)
        .output()
        .expect("planner binary should start")
}

fn run_synthetic() -> Output {
    Command::new(env!("CARGO_BIN_EXE_gpu-memory-pool-planner"))
        .args(["--synthetic", "42", "20", "32", "64"])
        .output()
        .expect("planner binary should start")
}

#[test]
fn fragmentation_example_has_stable_policy_metrics_and_expected_failures() {
    let first = run_example();
    let second = run_example();

    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(first.stdout, second.stdout);

    let report: Value = serde_json::from_slice(&first.stdout).expect("CLI output should be JSON");
    let results = report["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2);

    assert_eq!(results[0]["strategy"], "best_fit");
    assert_eq!(results[0]["peak_reserved_bytes"], 32);
    assert_eq!(results[0]["peak_live_bytes"], 32);
    assert_eq!(results[0]["failed_allocations"], 1);
    assert_eq!(results[0]["failure_events"], serde_json::json!([6]));

    assert_eq!(results[1]["strategy"], "size_class");
    assert_eq!(results[1]["peak_reserved_bytes"], 32);
    assert_eq!(results[1]["peak_live_bytes"], 32);
    assert_eq!(results[1]["internal_fragmentation_bytes_at_peak"], 16);
    assert_eq!(results[1]["failed_allocations"], 2);
    assert_eq!(results[1]["failure_events"], serde_json::json!([2, 3]));
}

#[test]
fn seeded_synthetic_comparison_is_deterministic() {
    let first = run_synthetic();
    let second = run_synthetic();

    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(first.stdout, second.stdout);

    let report: Value = serde_json::from_slice(&first.stdout).expect("CLI output should be JSON");
    let results = report["results"].as_array().expect("results array");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["strategy"], "best_fit");
    assert_eq!(results[1]["strategy"], "size_class");
    assert!(results.iter().all(|result| result["capacity_bytes"] == 64));
}
