use oci_registry_auth_analyzer::parse_header;
use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Stdio};

fn replay_fixture() -> (String, Vec<Value>) {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/flows.jsonl");
    let output = Command::new(env!("CARGO_BIN_EXE_oci-registry-auth-analyzer"))
        .arg(fixture)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start analyzer CLI")
        .wait_with_output()
        .expect("wait for analyzer CLI");
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("CLI output is UTF-8");
    let reports = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON report per fixture line"))
        .collect();
    (stdout, reports)
}

fn has_finding(report: &Value, code: &str) -> bool {
    report["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .any(|finding| finding["code"] == code)
}

#[test]
fn fixture_replay_is_stable_and_reports_normalized_scope_differences() {
    assert_eq!(
        parse_header("Bearer realm=x service=y")
            .expect_err("parameters require commas")
            .code,
        "malformed_parameter"
    );

    let (stdout, reports) = replay_fixture();
    let (second_stdout, _) = replay_fixture();

    assert_eq!(
        stdout, second_stdout,
        "normalized JSONL output must be stable"
    );
    assert_eq!(reports.len(), 4);
    assert_eq!(reports[0]["version"], 1);
    assert_eq!(reports[0]["line"], 1);

    let base_scopes = reports[0]["steps"].as_array().expect("steps array")[1]["scopes"]
        .as_array()
        .expect("scopes array");
    assert_eq!(base_scopes[0]["repository"], "team/base");
    assert_eq!(base_scopes[0]["actions"], serde_json::json!(["pull"]));
    assert_eq!(
        base_scopes[1]["actions"],
        serde_json::json!(["pull", "push"])
    );
    let initial_difference = reports[0]["scope_differences"]
        .as_array()
        .expect("scope difference array")
        .iter()
        .find(|difference| difference["step"] == 1 && difference["repository"] == "team/base")
        .expect("initial team/base request");
    assert_eq!(
        initial_difference["previous_actions"],
        serde_json::json!([])
    );
    assert_eq!(
        initial_difference["requested_actions"],
        serde_json::json!(["pull", "push"])
    );
    assert_eq!(
        initial_difference["added_actions"],
        serde_json::json!(["pull", "push"])
    );
    assert_eq!(initial_difference["removed_actions"], serde_json::json!([]));

    let expansion = reports[1]["scope_differences"]
        .as_array()
        .expect("scope difference array")
        .iter()
        .find(|difference| difference["step"] == 2 && difference["repository"] == "team/app")
        .expect("step 2 expansion for team/app");
    assert_eq!(expansion["previous_actions"], serde_json::json!(["pull"]));
    assert_eq!(
        expansion["requested_actions"],
        serde_json::json!(["pull", "push"])
    );
    assert_eq!(expansion["added_actions"], serde_json::json!(["push"]));
    assert_eq!(expansion["removed_actions"], serde_json::json!([]));
    assert!(has_finding(&reports[1], "overbroad_grant"));
    assert!(has_finding(&reports[1], "malformed_scope"));

    let narrowing = reports[1]["scope_differences"]
        .as_array()
        .expect("scope difference array")
        .iter()
        .find(|difference| difference["step"] == 3 && difference["repository"] == "team/app")
        .expect("step 3 narrowing for team/app");
    assert_eq!(
        narrowing["previous_actions"],
        serde_json::json!(["pull", "push"])
    );
    assert_eq!(narrowing["requested_actions"], serde_json::json!(["pull"]));
    assert_eq!(narrowing["added_actions"], serde_json::json!([]));
    assert_eq!(narrowing["removed_actions"], serde_json::json!(["push"]));

    assert!(has_finding(&reports[2], "repeated_parameter"));
    assert!(has_finding(&reports[2], "malformed_scope"));
    assert!(!has_finding(&reports[3], "overbroad_grant"));
    let same_step = reports[3]["scope_differences"]
        .as_array()
        .expect("scope difference array")
        .iter()
        .find(|difference| difference["repository"] == "team/shared")
        .expect("aggregated team/shared request");
    assert_eq!(
        same_step["requested_actions"],
        serde_json::json!(["pull", "push"])
    );
}
