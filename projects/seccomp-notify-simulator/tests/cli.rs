use std::{
    io::Write,
    process::{Command, Stdio},
};

fn fixture(name: &str) -> String {
    format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn run_fixture(name: &str) -> (i32, Vec<u8>, serde_json::Value) {
    let binary = env!("CARGO_BIN_EXE_seccomp-notify-simulator");
    let first = Command::new(binary).arg(fixture(name)).output().unwrap();
    let second = Command::new(binary).arg(fixture(name)).output().unwrap();
    assert_eq!(first.stdout, second.stdout, "CLI JSON must be byte-stable");
    assert!(first.stderr.is_empty());
    let parsed = serde_json::from_slice(&first.stdout).unwrap();
    (first.status.code().unwrap(), first.stdout, parsed)
}

fn closed_outcome(request_id: u64) -> serde_json::Value {
    serde_json::json!({
        "request_id": request_id,
        "decision": "failed_closed",
        "errno": 1,
        "response": {"kind": "error", "errno": 1},
        "broker_response": null,
        "matched_rule": null,
        "explanation": "listener is closed; configured failure policy applied",
        "latency_us": 0,
        "lifecycle": [
            {"state": "created", "at_us": 0},
            {"state": "listener_closed", "at_us": 0}
        ],
        "failure": "listener_closed"
    })
}

#[test]
fn timeout_and_closed_listener_fixtures_have_exact_deterministic_json() {
    let (status, _, timeout) = run_fixture("listener-timeout.json");
    assert_eq!(status, 2);
    assert_eq!(
        timeout,
        serde_json::json!({
            "total": 1,
            "allowed": 0,
            "denied": 0,
            "errno": 0,
            "failed_closed": 1,
            "failed": 1,
            "failures": {"listener_timeout": 1},
            "total_latency_us": 40,
            "max_latency_us": 40,
            "outcomes": [{
                "request_id": 1,
                "decision": "failed_closed",
                "errno": 1,
                "response": {"kind": "error", "errno": 1},
                "broker_response": null,
                "matched_rule": 0,
                "explanation": "read-only openat; listener timed out before response; configured failure policy applied",
                "latency_us": 40,
                "lifecycle": [
                    {"state": "created", "at_us": 0},
                    {"state": "delivered", "at_us": 10},
                    {"state": "evaluated", "at_us": 20},
                    {"state": "timed_out", "at_us": 40}
                ],
                "failure": "listener_timeout"
            }]
        })
    );

    let (status, _, closed) = run_fixture("fail-closed.json");
    assert_eq!(status, 2);
    assert_eq!(
        closed,
        serde_json::json!({
            "total": 2,
            "allowed": 0,
            "denied": 0,
            "errno": 0,
            "failed_closed": 2,
            "failed": 2,
            "failures": {"listener_closed": 2},
            "total_latency_us": 0,
            "max_latency_us": 0,
            "outcomes": [closed_outcome(1), closed_outcome(2)]
        })
    );
}

#[test]
fn policy_incompatible_broker_response_fails_closed() {
    let binary = env!("CARGO_BIN_EXE_seccomp-notify-simulator");
    let scenario = r#"{"listener":{"open":true,"timeout_us":100,"fail_closed":true},"policy":{"rules":[],"default":{"kind":"allow"}},"requests":[{"id":9,"pid":1,"syscall":"read","args":[0,0,0,0,0,0]}],"responses":{"9":{"kind":"error","errno":13}}}"#;
    let run = || {
        let mut child = Command::new(binary)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(scenario.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let first = run();
    let second = run();
    assert_eq!(first.status.code(), Some(2));
    assert_eq!(first.stdout, second.stdout);
    let output: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(output["failed"], 1);
    assert_eq!(output["failures"]["invalid_response"], 1);
    assert_eq!(output["outcomes"][0]["decision"], "failed_closed");
    assert_eq!(output["outcomes"][0]["broker_response"]["errno"], 13);
}
