use sql_lock_conflict_analyzer::{analyze, parse_trace};

fn fixture(name: &str) -> String { std::fs::read_to_string(format!("{}/fixtures/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap() }

#[test]
fn detects_stable_deadlock_cycle_and_conflict_graph() {
    let trace = parse_trace(&fixture("deadlock"), 4096, 20).unwrap();
    let report = analyze(&trace);
    assert_eq!(report.wait_for.len(), 2);
    assert_eq!(report.deadlocks[0].transactions, ["tx-a", "tx-b"]);
    assert_eq!(report.deadlocks[0].resources, ["accounts:2", "accounts:1"]);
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
}

#[test]
fn reports_unsupported_and_enforces_bounds() {
    let input = fixture("unsupported");
    let report = analyze(&parse_trace(&input, 4096, 20).unwrap());
    assert_eq!(report.diagnostics[0].kind, "unsupported_construct");
    assert!(parse_trace(&input, 2, 20).is_err());
    assert!(parse_trace(&input, 4096, 1).is_err());
}
