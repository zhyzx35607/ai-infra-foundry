use std::{fs, process::Command};

fn fixture(name: &str) -> String {
    format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn validate_and_plan_cli_are_successful_and_deterministic() {
    let bin = env!("CARGO_BIN_EXE_semantic-config-diff");
    let valid = Command::new(bin)
        .args([
            "validate",
            "--schema",
            &fixture("schema-v1.json"),
            "--config",
            &fixture("config.json"),
        ])
        .output()
        .unwrap();
    assert!(valid.status.success());
    assert!(String::from_utf8_lossy(&valid.stdout).contains("\"valid\": true"));

    let args = [
        "plan",
        "--from-schema",
        &fixture("schema-v1.json"),
        "--to-schema",
        &fixture("schema-v2.json"),
    ];
    let first = Command::new(bin).args(args).output().unwrap();
    let second = Command::new(bin).args(args).output().unwrap();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    let plan: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(plan["steps"][0]["path"], "region");
    assert_eq!(plan["steps"][1]["path"], "retries");
}

#[test]
fn invalid_enum_and_lossy_plan_fail_cli() {
    let bin = env!("CARGO_BIN_EXE_semantic-config-diff");
    let bad_config =
        std::env::temp_dir().join(format!("semantic-config-bad-{}.json", std::process::id()));
    fs::write(&bad_config, r#"{"mode":"unsafe","retries":1}"#).unwrap();
    let validate = Command::new(bin)
        .args([
            "validate",
            "--schema",
            &fixture("schema-v1.json"),
            "--config",
            bad_config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let _ = fs::remove_file(bad_config);
    assert!(!validate.status.success());
    let plan = Command::new(bin)
        .args([
            "plan",
            "--from-schema",
            &fixture("schema-v1.json"),
            "--to-schema",
            &fixture("schema-v1.json"),
        ])
        .output()
        .unwrap();
    assert!(!plan.status.success());
}
