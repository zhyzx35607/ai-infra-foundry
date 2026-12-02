use mvcc_anomaly_explorer::{analyze, parse_jsonl, Operation, Schedule, Transaction};
fn tx(id: &str, snapshot: usize, operations: Vec<Operation>) -> Transaction { Transaction { id: id.into(), snapshot, operations } }
fn schedule(transactions: Vec<Transaction>, commits: &[&str]) -> Schedule { Schedule { transactions, commit_order: commits.iter().map(|id| (*id).into()).collect() } }
#[test]
fn classifies_write_skew_and_serializable_schedules() {
    let skew = schedule(vec![tx("A", 0, vec![Operation::Read { key: "x".into() }, Operation::Write { key: "y".into() }]), tx("B", 0, vec![Operation::Read { key: "y".into() }, Operation::Write { key: "x".into() }])], &["A", "B"]);
    let safe = schedule(vec![tx("A", 0, vec![Operation::Write { key: "x".into() }]), tx("B", 1, vec![Operation::Read { key: "x".into() }])], &["A", "B"]);
    assert_eq!(analyze(&skew).unwrap().findings[0].classification, "write_skew");
    assert_eq!(analyze(&safe).unwrap().findings[0].classification, "serializable");
}
#[test]
fn stale_blind_write_aborts_under_first_committer_wins() {
    let input = r#"{"transactions":[{"id":"A","snapshot":0,"operations":[{"op":"write","key":"x"}]},{"id":"B","snapshot":0,"operations":[{"op":"write","key":"x"}]}],"commit_order":["A","B"]}"#;
    let parsed = parse_jsonl(input, 1024, 1).unwrap();
    let output = analyze(&parsed[0]).unwrap();
    assert_eq!(output.aborted_transactions, vec!["B"]);
    assert_eq!(output.findings[0].classification, "first_committer_wins_abort");
    let non_conflicting = schedule(vec![tx("A", 0, vec![Operation::Write { key: "x".into() }]), tx("B", 0, vec![Operation::Write { key: "y".into() }])], &["A", "B"]);
    assert_eq!(analyze(&non_conflicting).unwrap().findings[0].classification, "serializable");
}
#[test]
fn output_is_deterministic() {
    let input = r#"{"transactions":[{"id":"A","snapshot":0,"operations":[{"op":"read","key":"x"},{"op":"write","key":"y"}]},{"id":"B","snapshot":0,"operations":[{"op":"read","key":"y"},{"op":"write","key":"x"}]}],"commit_order":["A","B"]}"#;
    let schedules = parse_jsonl(input, 2048, 1).unwrap();
    assert_eq!(serde_json::to_string(&analyze(&schedules[0]).unwrap()).unwrap(), serde_json::to_string(&analyze(&schedules[0]).unwrap()).unwrap());
}
