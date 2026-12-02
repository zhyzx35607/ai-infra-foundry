use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn replay_explains_fresh_conditional_origin_and_malformed_cases() {
    let input = br#"{"request_time":100,"response_time":100,"now":101,"request_headers":{},"response_headers":{"Cache-Control":"max-age=60"}}
{"request_time":100,"response_time":100,"now":120,"request_headers":{},"response_headers":{"Cache-Control":"max-age=1","ETag":"\"v1\""}}
{"request_time":100,"response_time":100,"now":120,"request_headers":{},"response_headers":{"Cache-Control":"max-age=1"}}
{"request_time":100,"response_time":100,"now":101,"request_headers":{},"response_headers":{"Cache-Control":"max-age=bad","Age":"-4","Date":"nonsense"}}
"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_http-cache-policy-engine"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0]["decision"], "fresh_hit");
    assert_eq!(lines[0]["reason_code"], "fresh");
    assert_eq!(lines[1]["decision"], "conditional_request");
    assert_eq!(lines[1]["conditional_request"]["header"], "If-None-Match");
    assert_eq!(lines[2]["decision"], "origin_fetch");
    assert_eq!(lines[3]["reason_code"], "response_stale");
    assert_eq!(lines[3]["diagnostics"].as_array().unwrap().len(), 3);

    let summary = &lines[4];
    assert_eq!(summary["type"], "summary");
    assert_eq!(summary["exchanges"], 4);
    assert_eq!(summary["hits"], 1);
    assert_eq!(summary["revalidations"], 1);
    assert_eq!(summary["origin_fetches"], 2);
    assert_eq!(summary["decisions"]["fresh_hit"], 1);
    assert_eq!(summary["decisions"]["conditional_request"], 1);
    assert_eq!(summary["reason_codes"]["response_stale"], 3);
}
