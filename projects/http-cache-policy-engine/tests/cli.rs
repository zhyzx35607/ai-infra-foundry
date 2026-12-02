use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn jsonl_emits_ordered_results_and_aggregate() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_http-cache-policy-engine"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(br#"{"request_time":100,"response_time":100,"now":101,"request_headers":{},"response_headers":{"Cache-Control":"max-age=60"}}
{"request_time":100,"response_time":100,"now":101,"request_headers":{},"response_headers":{"Cache-Control":"no-store"}}
"#).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["decision"], "cache");
    assert_eq!(lines[1]["decision"], "bypass");
    assert_eq!(lines[2]["type"], "summary");
    assert_eq!(lines[2]["decisions"]["cache"], 1);
    assert_eq!(lines[2]["decisions"]["bypass"], 1);
}
