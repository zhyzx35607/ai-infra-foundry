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

#[test]
fn committed_scenarios_match_expected_cache_decisions() {
    let manifest = env!("CARGO_MANIFEST_DIR");
    for (scenario, expected_decisions, expected_ages, expected_fetches) in [
        ("freshness", vec!["miss", "hit"], vec![None, Some(10)], 1),
        (
            "validator-revalidation",
            vec!["miss", "revalidated"],
            vec![None, Some(8)],
            2,
        ),
        ("no-store", vec!["miss", "miss"], vec![None, None], 2),
        (
            "malformed-directives",
            vec!["miss", "miss"],
            vec![None, Some(7)],
            2,
        ),
        ("shared-cache", vec!["miss", "hit"], vec![None, Some(10)], 1),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_http-cache-semantics-sim"))
            .arg(format!("{manifest}/scenarios/{scenario}.jsonl"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let events = result["events"].as_array().unwrap();
        assert_eq!(events.len(), expected_decisions.len(), "{scenario}");
        for ((event, decision), age) in events.iter().zip(expected_decisions).zip(expected_ages) {
            assert_eq!(event["decision"], decision, "{scenario}");
            assert_eq!(
                event["current_age"],
                age.map(serde_json::Value::from)
                    .unwrap_or(serde_json::Value::Null),
                "{scenario}"
            );
        }
        assert_eq!(
            result["metrics"]["origin_requests"], expected_fetches,
            "{scenario}"
        );
    }
}
