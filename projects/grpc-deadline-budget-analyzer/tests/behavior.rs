use std::io::Cursor;

use grpc_deadline_budget_analyzer::{analyze_jsonl, Limits};

fn analyze(input: &str) -> grpc_deadline_budget_analyzer::Analysis {
    analyze_jsonl(Cursor::new(input), Limits::default()).expect("valid JSONL trace")
}

#[test]
fn nested_deadline_retries_have_exact_remaining_budget_and_replay_deterministically() {
    let fixture = include_str!("../fixtures/nested_retry.jsonl");
    let first = analyze(fixture);
    let replay = analyze(fixture);

    assert_eq!(
        serde_json::to_value(&first).expect("analysis serializes"),
        serde_json::to_value(&replay).expect("replay serializes")
    );

    let retry = first
        .findings
        .iter()
        .find(|finding| finding.code == "over_budget_retry")
        .expect("retry timeout exceeds its remaining deadline budget");
    assert_eq!(retry.trace_id, "trace-1");
    assert_eq!(retry.call_id.as_deref(), Some("inventory-1"));
    assert_eq!(retry.at_ns, Some(80));
    assert_eq!(retry.remaining_budget_ns, Some(40));
    assert_eq!(retry.evidence_path, ["frontend-1", "inventory-1"]);

    let missing = first
        .findings
        .iter()
        .find(|finding| finding.code == "unpropagated_deadline")
        .expect("child call omitted its parent's deadline");
    assert_eq!(missing.call_id.as_deref(), Some("cache-1"));
    assert_eq!(missing.remaining_budget_ns, Some(100));
    assert_eq!(missing.evidence_path, ["frontend-1", "cache-1"]);
}

#[test]
fn malformed_monotonic_and_call_sequences_produce_findings() {
    let input = concat!(
        "{\"type\":\"call_start\",\"trace_id\":\"trace-bad\",\"at_ns\":10,\"call_id\":\"root\",\"parent_call_id\":null,\"service\":\"api\",\"method\":\"/Get\"}\n",
        "{\"type\":\"completion\",\"trace_id\":\"trace-bad\",\"at_ns\":9,\"call_id\":\"root\",\"status\":\"OK\"}\n",
        "{\"type\":\"attempt\",\"trace_id\":\"trace-bad\",\"at_ns\":11,\"call_id\":\"root\",\"number\":1}\n"
    );
    let analysis = analyze(input);

    assert!(analysis
        .findings
        .iter()
        .any(|finding| finding.code == "non_monotonic_time"));
    assert!(analysis
        .findings
        .iter()
        .any(|finding| finding.code == "impossible_sequence"));
}

#[test]
fn deadline_amplification_fanout_and_trace_caps_are_reported() {
    let input = concat!(
        "{\"type\":\"call_start\",\"trace_id\":\"trace-caps\",\"at_ns\":0,\"call_id\":\"root\",\"parent_call_id\":null,\"service\":\"api\",\"method\":\"/Root\"}\n",
        "{\"type\":\"deadline\",\"trace_id\":\"trace-caps\",\"at_ns\":1,\"call_id\":\"root\",\"deadline_ns\":100}\n",
        "{\"type\":\"call_start\",\"trace_id\":\"trace-caps\",\"at_ns\":2,\"call_id\":\"child-a\",\"parent_call_id\":\"root\",\"service\":\"worker\",\"method\":\"/A\"}\n",
        "{\"type\":\"deadline\",\"trace_id\":\"trace-caps\",\"at_ns\":3,\"call_id\":\"child-a\",\"deadline_ns\":110}\n",
        "{\"type\":\"call_start\",\"trace_id\":\"trace-caps\",\"at_ns\":4,\"call_id\":\"child-b\",\"parent_call_id\":\"root\",\"service\":\"worker\",\"method\":\"/B\"}\n"
    );
    let limits = Limits {
        max_fanout: 1,
        ..Limits::default()
    };
    let analysis = analyze_jsonl(Cursor::new(input), limits).expect("valid JSONL trace");
    assert!(analysis
        .findings
        .iter()
        .any(|finding| finding.code == "deadline_amplification"));
    assert!(analysis
        .findings
        .iter()
        .any(|finding| finding.code == "excessive_fanout"));

    let bounded_limits = Limits {
        max_events_per_trace: 1,
        ..limits
    };
    let bounded =
        analyze_jsonl(Cursor::new(input), bounded_limits).expect("bounded analysis succeeds");
    assert!(bounded
        .findings
        .iter()
        .any(|finding| finding.code == "trace_event_limit_exceeded"));
}
