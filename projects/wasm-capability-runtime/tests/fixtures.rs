use serde_json::Value;
use std::{path::PathBuf, process::Command};

fn run_fixture(fixture: &str) -> std::process::Output {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    Command::new(env!("CARGO_BIN_EXE_wasm-capability-runtime"))
        .args([
            "--fixture",
            project
                .join("examples/fixtures")
                .join(fixture)
                .to_str()
                .unwrap(),
            "--manifest",
            project
                .join("examples/fixtures/policy.json")
                .to_str()
                .unwrap(),
        ])
        .output()
        .unwrap()
}

#[test]
fn granted_and_denied_fixture_calls_emit_decisions() {
    let allowed = run_fixture("allowed.json");
    assert!(allowed.status.success());
    let allowed: Value = serde_json::from_slice(&allowed.stdout).unwrap();
    assert_eq!(allowed["result"], "ok");
    assert_eq!(allowed["decisions"].as_array().unwrap().len(), 3);
    assert!(allowed["decisions"].as_array().unwrap().iter().all(|item| item["allowed"] == true));

    let denied = run_fixture("denied.json");
    assert!(!denied.status.success());
    let denied: Value = serde_json::from_slice(&denied.stdout).unwrap();
    assert_eq!(denied["error"]["kind"], "capability_denied");
    assert_eq!(denied["error"]["capability"], "key-value namespace not granted");
    assert_eq!(denied["decisions"][0]["sequence"], 0);
    assert_eq!(denied["decisions"][0]["call"]["namespace"], "secrets");
    assert_eq!(denied["decisions"][0]["allowed"], false);
    assert_eq!(denied["decisions"][0]["reason"], "key-value namespace not granted");
}
