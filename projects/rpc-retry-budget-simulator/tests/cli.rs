use std::process::Command;

#[test]
fn cli_emits_json_metrics_and_thresholds_for_run_and_load_sweep() {
    let binary = env!("CARGO_BIN_EXE_rpc-retry-budget-simulator");
    let run = Command::new(binary).arg("run").output().unwrap();
    assert!(run.status.success());
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert!(report["requests"].as_u64().unwrap() > 0);
    assert!(report["overload"].is_boolean());

    let sweep = Command::new(binary)
        .args(["load-sweep", "--multipliers", "0.5,2"])
        .output()
        .unwrap();
    assert!(sweep.status.success());
    let points: serde_json::Value = serde_json::from_slice(&sweep.stdout).unwrap();
    assert_eq!(points.as_array().unwrap().len(), 2);
    assert!(points[0]["overload_threshold"].is_boolean());
    assert!(points[0]["retry_storm_threshold"].is_boolean());
    assert_eq!(points[1]["load_multiplier"], 2.0);
}

#[test]
fn cli_rejects_invalid_sweep_values() {
    let output = Command::new(env!("CARGO_BIN_EXE_rpc-retry-budget-simulator"))
        .args(["load-sweep", "--multipliers", "0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
}
