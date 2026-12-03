use sql_lock_conflict_analyzer::{analyze, parse_trace};
use std::process::Command;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn detects_stable_deadlock_cycle_and_conflict_graph() {
    let trace = parse_trace(&fixture("deadlock"), 4096, 20).unwrap();
    let report = analyze(&trace);
    assert_eq!(report.wait_for.len(), 2);
    assert_eq!(report.deadlocks[0].transactions, ["tx-a", "tx-b"]);
    assert_eq!(report.deadlocks[0].resources, ["accounts:2", "accounts:1"]);
}

#[test]
fn cycle_witnesses_are_canonical_and_keep_resource_provenance() {
    let trace = r#"
{"type":"acquire","transaction":"tx-a","resource":"r3","mode":"exclusive"}
{"type":"acquire","transaction":"tx-b","resource":"r2","mode":"exclusive"}
{"type":"acquire","transaction":"tx-b","resource":"r1","mode":"exclusive"}
{"type":"wait","transaction":"tx-a","resource":"r2","mode":"exclusive"}
{"type":"wait","transaction":"tx-b","resource":"r3","mode":"exclusive"}
{"type":"wait","transaction":"tx-a","resource":"r1","mode":"exclusive"}
"#;
    let report = analyze(&parse_trace(trace, 4096, 20).unwrap());
    assert_eq!(report.wait_for.len(), 3);
    assert_eq!(report.deadlocks.len(), 1);
    assert_eq!(report.deadlocks[0].transactions, ["tx-a", "tx-b"]);
    // When multiple resources induce the same edge, the witness picks the
    // lexicographically smallest resource deterministically.
    assert_eq!(report.deadlocks[0].resources, ["r1", "r3"]);
}

#[test]
fn shared_locks_do_not_conflict_and_orders_have_provenance() {
    let report = analyze(&parse_trace(&fixture("non-conflicting"), 4096, 20).unwrap());
    assert!(report.wait_for.is_empty());
    assert!(report.deadlocks.is_empty());
    let report = analyze(&parse_trace(&fixture("inversion"), 4096, 20).unwrap());
    assert_eq!(report.lock_order_inversions.len(), 1);
    assert_eq!(report.lock_order_inversions[0].first_transaction, "tx-a");
    assert_eq!(report.lock_order_inversions[0].second_transaction, "tx-b");
    assert_eq!(report.lock_order_inversions[0].first_resource, "accounts");
    assert_eq!(report.lock_order_inversions[0].second_resource, "ledger");
}

#[test]
fn reports_unsupported_and_enforces_bounds() {
    let input = fixture("unsupported");
    let report = analyze(&parse_trace(&input, 4096, 20).unwrap());
    assert_eq!(report.diagnostics[0].kind, "unsupported_construct");
    assert_eq!(report.diagnostics[0].event_index, 1);
    assert!(report.diagnostics[0].message.contains("select_for_update"));
    assert_eq!(report.diagnostics[1].kind, "unsupported_event_type");
    assert_eq!(report.diagnostics[1].event_index, 2);
    assert!(report.diagnostics[1].message.contains("commit"));
    assert!(report.coverage.contains("not inferred"));
    assert!(parse_trace(&input, 2, 20).is_err());
    assert!(parse_trace(&input, 4096, 1).is_err());
    let unknown = parse_trace(r#"{"type":"commit","transaction":"tx-a"}"#, 4096, 20).unwrap();
    let report = analyze(&unknown);
    assert_eq!(report.diagnostics[0].kind, "unsupported_event_type");
    assert_eq!(report.diagnostics[0].event_index, 0);
    assert!(report.diagnostics[0].message.contains("commit"));
}

#[test]
fn released_holders_do_not_leave_stale_wait_edges() {
    let trace = r#"
{"type":"acquire","transaction":"tx-a","resource":"accounts:1","mode":"exclusive"}
{"type":"wait","transaction":"tx-b","resource":"accounts:1","mode":"exclusive"}
{"type":"release","transaction":"tx-a","resource":"accounts:1"}
"#;
    let report = analyze(&parse_trace(trace, 4096, 20).unwrap());
    assert!(report.wait_for.is_empty());
    assert!(report.deadlocks.is_empty());
}

#[test]
fn jsonl_cli_emits_machine_readable_coverage_diagnostics() {
    let output = Command::new(env!("CARGO_BIN_EXE_sql-lock-conflict-analyzer"))
        .arg(format!(
            "{}/fixtures/unsupported.jsonl",
            env!("CARGO_MANIFEST_DIR")
        ))
        .output()
        .unwrap();
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["diagnostics"][0]["kind"], "unsupported_construct");
    assert_eq!(report["diagnostics"][0]["event_index"], 1);
    assert_eq!(report["diagnostics"][1]["kind"], "unsupported_event_type");
    assert_eq!(report["diagnostics"][1]["event_index"], 2);
    assert!(report["coverage"]
        .as_str()
        .unwrap()
        .contains("not inferred"));
}
