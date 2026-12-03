use serde_json::Value;
use std::{path::PathBuf, process::Command};

#[test]
fn jsonl_cli_replays_fixture_and_emits_requested_metrics() {
    let project_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = project_dir.join("config.example.json");
    let trace = project_dir.join("fixtures/seeded-multitenant.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_resource-admission_controller"))
        .args([
            "--config",
            config.to_str().unwrap(),
            "--trace",
            trace.to_str().unwrap(),
        ])
        .output()
        .expect("CLI starts");

    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).expect("CLI emits JSON");
    assert_eq!(report["utilization"]["accelerator_mb"], 8_000);
    assert_eq!(report["utilization_fraction"]["accelerator"], 0.5);
    assert_eq!(report["utilization_fraction"]["cpu"], 0.25);
    assert_eq!(report["tenant_metrics"]["batch"]["admitted"], 2);
    assert_eq!(report["tenant_metrics"]["batch"]["wait_ms"], 600);
    assert_eq!(
        report["tenant_metrics"]["batch"]["admission_share"],
        2.0 / 3.0
    );
    assert_eq!(report["jain_fairness"], 0.9);
    assert_eq!(report["average_wait_ms"], 200.0);
    assert!(report["events"].as_array().unwrap().iter().any(|event| {
        event["result"]["decision"] == "preempted"
            && event["result"]["id"] == "batch-1"
            && event["result"]["by"] == "interactive-1"
            && event["result"]["reason"] == "higher_priority_workload"
    }));
}
