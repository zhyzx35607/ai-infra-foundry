use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn fixture_replay_has_stable_decisions_diagnostics_and_counts() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_http-cache-policy-engine"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(include_str!("../fixtures/replay.jsonl").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect();

    let expected = [
        ("fresh_hit", "fresh"),
        ("conditional_request", "response_stale"),
        ("origin_fetch", "response_stale"),
        ("conditional_request", "must_revalidate_stale"),
        ("stale_hit", "request_max_stale"),
        ("conditional_request", "request_no_cache"),
        ("fresh_hit", "fresh"),
        ("origin_fetch", "response_stale"),
        ("fresh_hit", "fresh"),
        ("conditional_request", "response_stale"),
        ("conditional_request", "response_stale"),
        ("conditional_request", "response_stale"),
        ("cache_miss", "only_if_cached_miss"),
    ];
    assert_eq!(lines.len(), expected.len() + 1);
    for (result, (decision, reason)) in lines.iter().zip(expected) {
        assert_eq!(result["decision"], decision);
        assert_eq!(result["reason_code"], reason);
    }
    assert_eq!(lines[1]["conditional_request"]["header"], "If-None-Match");
    assert_eq!(
        lines[6]["diagnostics"][0]["message"],
        "duplicate directive ignored"
    );
    assert_eq!(lines[7]["diagnostics"].as_array().unwrap().len(), 3);
    assert_eq!(lines[9]["revalidation"]["outcome"], "not_modified");
    assert_eq!(
        lines[9]["revalidation"]["reason_code"],
        "revalidated_not_modified"
    );
    assert_eq!(
        lines[10]["revalidation"]["reason_code"],
        "revalidation_modified"
    );
    assert_eq!(lines[11]["revalidation"]["outcome"], "failure");
    assert_eq!(lines[11]["revalidation"]["reason_code"], "stale_if_error");

    assert_eq!(
        lines[13],
        serde_json::json!({
            "type": "summary",
            "exchanges": 13,
            "hits": 6,
            "revalidations": 6,
            "origin_fetches": 2,
            "stale_responses_served": 2,
            "revalidation_outcomes": {
                "failure": 1,
                "modified": 1,
                "not_modified": 1,
            },
            "revalidation_decisions": {
                "fresh_hit": 1,
                "origin_fetch": 1,
                "stale_hit": 1,
            },
            "stale_responses_served_after_failed_revalidation": 1,
            "decisions": {
                "bypass": 0,
                "cache_miss": 1,
                "conditional_request": 6,
                "fresh_hit": 3,
                "origin_fetch": 2,
                "stale_hit": 1,
            },
            "reason_codes": {
                "fresh": 3,
                "must_revalidate_stale": 1,
                "only_if_cached_miss": 1,
                "request_max_stale": 1,
                "request_no_cache": 1,
                "response_stale": 6,
            },
        })
    );
}
