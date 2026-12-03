use std::io::Write;
use std::process::{Command, Stdio};

const TRACE: &str = concat!(
    r#"{"kind":"enqueue","record":{"id":"first-try","payload":{"value":1},"created_at":0,"max_attempts":3}}"#,
    "\n",
    r#"{"kind":"claim","id":"first-try","owner":"worker-a","now":0,"lease_until":5}"#,
    "\n",
    r#"{"kind":"acknowledge","id":"first-try","token":{"generation":1,"owner":"worker-a"},"now":1}"#,
    "\n",
    r#"{"kind":"enqueue","record":{"id":"retry","payload":{},"created_at":0,"max_attempts":3}}"#,
    "\n",
    r#"{"kind":"claim","id":"retry","owner":"worker-b","now":0,"lease_until":5}"#,
    "\n",
    r#"{"kind":"retry","id":"retry","token":{"generation":2,"owner":"worker-b"},"now":1,"available_at":5}"#,
    "\n",
    r#"{"kind":"claim","id":"retry","owner":"worker-b","now":5,"lease_until":10}"#,
    "\n",
    r#"{"kind":"acknowledge","id":"retry","token":{"generation":3,"owner":"worker-b"},"now":6}"#,
    "\n",
    r#"{"kind":"enqueue","record":{"id":"crash-recovery","payload":{},"created_at":0,"max_attempts":3}}"#,
    "\n",
    r#"{"kind":"claim","id":"crash-recovery","owner":"worker-c","now":0,"lease_until":5}"#,
    "\n",
    r#"{"kind":"claim","id":"crash-recovery","owner":"worker-d","now":5,"lease_until":10}"#,
    "\n",
    r#"{"kind":"acknowledge","id":"crash-recovery","token":{"generation":5,"owner":"worker-d"},"now":6}"#,
    "\n",
    r#"{"kind":"enqueue","record":{"id":"dead-letter","payload":{},"created_at":0,"max_attempts":1}}"#,
    "\n",
    r#"{"kind":"claim","id":"dead-letter","owner":"worker-e","now":0,"lease_until":5}"#,
    "\n",
    r#"{"kind":"retry","id":"dead-letter","token":{"generation":6,"owner":"worker-e"},"now":1,"available_at":5}"#,
    "\n",
    r#"{"kind":"enqueue","record":{"id":"still-pending","payload":{},"created_at":0,"max_attempts":2}}"#,
    "\n",
);

fn run_cli(input: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_outbox-sim"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start outbox-sim");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())
        .expect("write JSONL trace");
    child.wait_with_output().expect("wait for outbox-sim")
}

#[test]
fn fixed_trace_replays_identically_and_recovers_expired_delivery() {
    let first = run_cli(TRACE);
    let second = run_cli(TRACE);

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
    assert_eq!(
        String::from_utf8(first.stdout).unwrap().trim(),
        r#"{"pending":1,"delivered":3,"retried":2,"dead_lettered":1}"#
    );
}

#[test]
fn cli_rejects_an_invalid_transition() {
    let output = run_cli(
        "{\"kind\":\"acknowledge\",\"id\":\"missing\",\"token\":{\"generation\":1,\"owner\":\"worker\"},\"now\":0}\n",
    );

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid trace"));
}
