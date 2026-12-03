use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn eval_reads_a_json_plan_from_stdin_and_emits_json_results() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_prometheus-range-kernel"))
        .arg("eval")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            br#"{"function":"increase","range_ms":2000,"evaluation":{"start_ms":2000,"end_ms":2000,"step_ms":1000},"series":[{"labels":{"job":"api"},"samples":[{"timestamp_ms":1000,"value":10.0},{"timestamp_ms":2000,"value":3.0}]}]}"#,
        )
        .unwrap();

    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["function"], "increase");
    assert_eq!(result["results"][0]["labels"]["job"], "api");
    assert_eq!(result["results"][0]["points"][0]["evaluation_ms"], 2000);
    assert_eq!(
        result["results"][0]["points"][0]["result"]["status"],
        "value"
    );
    assert_eq!(result["results"][0]["points"][0]["result"]["value"], 6.0);
}
