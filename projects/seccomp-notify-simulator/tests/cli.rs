use std::{fs, process::Command};

fn fixture(name: &str) -> String {
    format!("{}/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn timeout_and_listener_closure_are_deterministic_and_fail_closed() {
    let binary = env!("CARGO_BIN_EXE_seccomp-notify-simulator");
    for (name, expected_failed, expected_exit) in
        [("listener-timeout.json", 1, 2), ("fail-closed.json", 2, 2)]
    {
        let args = [fixture(name)];
        let first = Command::new(binary).args(&args).output().unwrap();
        let second = Command::new(binary).args(&args).output().unwrap();
        assert_eq!(first.status.code(), Some(expected_exit));
        assert_eq!(first.stdout, second.stdout);
        let output: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
        assert_eq!(output["failed"], expected_failed);
        assert_eq!(
            output["failures"]["listenerclosed"].as_u64().unwrap_or(0)
                + output["failures"]["listenertimeout"].as_u64().unwrap_or(0),
            expected_failed as u64
        );
        assert_eq!(
            output["total_latency_us"],
            if name == "listener-timeout.json" {
                0
            } else {
                50
            }
        );
        assert_eq!(output["outcomes"][0]["decision"], "failed_closed");
    }
}

#[test]
fn invalid_response_fails_closed_with_stable_json() {
    let binary = env!("CARGO_BIN_EXE_seccomp-notify-simulator");
    let path = std::env::temp_dir().join(format!("seccomp-notify-{}.json", std::process::id()));
    fs::write(&path, r#"{"listener":{"open":true,"timeout_us":30,"fail_closed":true},"policy":{"rules":[],"default":{"kind":"allow"}},"requests":[{"id":9,"pid":1,"syscall":"read","args":[]}],"responses":{"9":{"kind":"error","errno":0}}}"#).unwrap();
    let first = Command::new(binary).arg(&path).output().unwrap();
    let second = Command::new(binary).arg(&path).output().unwrap();
    let _ = fs::remove_file(path);
    assert_eq!(first.status.code(), Some(2));
    assert_eq!(first.stdout, second.stdout);
    let output: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(output["failed"], 1);
    assert_eq!(output["outcomes"][0]["failure"], "invalid_response");
}
