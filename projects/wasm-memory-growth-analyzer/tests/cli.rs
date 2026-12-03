use std::{path::PathBuf, process::Command};

fn invoke(module: &str) -> std::process::Output {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    Command::new(env!("CARGO_BIN_EXE_wasm-memory-growth-analyzer"))
        .arg(fixtures.join(module))
        .arg(fixtures.join("events.json"))
        .output()
        .expect("run analyzer CLI")
}

#[test]
fn cli_output_is_deterministic_and_exit_codes_match_findings() {
    let first = invoke("bounded.wasm");
    let second = invoke("bounded.wasm");
    assert_eq!(first.status.code(), Some(0));
    assert_eq!(first.stdout, second.stdout);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(report["summaries"][0]["peak_pages"], 5);

    let failed_growth = invoke("growth-failure.wasm");
    assert_eq!(failed_growth.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&failed_growth.stdout).unwrap();
    assert_eq!(report["findings"][0]["code"], "growth_failure_risk");
    assert_eq!(report["findings"][0]["event"], 1);

    let invalid_arguments = Command::new(env!("CARGO_BIN_EXE_wasm-memory-growth-analyzer"))
        .arg("--unknown")
        .output()
        .expect("run analyzer with invalid arguments");
    assert_eq!(invalid_arguments.status.code(), Some(2));
}
