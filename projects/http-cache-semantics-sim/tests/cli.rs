use std::{
    io::Write,
    process::{Command, Stdio},
};

#[test]
fn max_events_truncates_replay_and_metrics() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_http-cache-semantics-sim"))
        .args(["--max-events", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(
        b"{\"type\":\"invalidate\",\"at\":0,\"key\":\"/a\"}\n{\"type\":\"invalidate\",\"at\":1,\"key\":\"/b\"}\n",
    ).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["events"].as_array().unwrap().len(), 1);
    assert_eq!(result["metrics"]["invalidations"], 1);
}
