use mvcc_anomaly_explorer::{analyze, parse_jsonl, Analysis, ConflictKind, Schedule};

fn analyze_fixture(input: &str) -> (Schedule, Analysis) {
    let schedules = parse_jsonl(input, 4096, 1).unwrap();
    assert_eq!(schedules.len(), 1);
    let schedule = schedules.into_iter().next().unwrap();
    let output = analyze(&schedule).unwrap();
    assert_eq!(output.bounds.schedules_examined, 1);
    assert_eq!(output.bounds.schedules_limit, 1);
    (schedule, output)
}

#[test]
fn write_skew_fixture_reports_cycle_and_conflict_edges() {
    let (_, output) = analyze_fixture(include_str!("fixtures/write-skew.jsonl"));
    let finding = &output.findings[0];

    assert_eq!(finding.classification, "write_skew");
    assert_eq!(finding.witness, ["T1", "T2"]);
    assert_eq!(finding.cycle, ["T1", "T2"]);
    assert_eq!(finding.witness_schedule.commit_order, ["T1", "T2"]);
    assert_eq!(finding.witness_schedule.transactions.len(), 2);
    assert!(finding
        .witness_schedule
        .transactions
        .iter()
        .all(|transaction| transaction.operations.len() == 2));
    assert!(finding.explanation.contains("T1 -> T2"));
    assert!(finding.explanation.contains("T2 -> T1"));
    assert_eq!(output.conflict_edges.len(), 2);
    assert!(output.conflict_edges.iter().any(|edge| {
        edge.from == "T1" && edge.to == "T2" && edge.kind == ConflictKind::AntiDependency
    }));
    assert!(output.conflict_edges.iter().any(|edge| {
        edge.from == "T2" && edge.to == "T1" && edge.kind == ConflictKind::AntiDependency
    }));
}

#[test]
fn blind_write_fixture_reports_first_committer_wins_abort() {
    let (_, output) = analyze_fixture(include_str!("fixtures/blind-write.jsonl"));

    assert_eq!(
        output.findings[0].classification,
        "first_committer_wins_abort"
    );
    assert_eq!(output.findings[0].witness, ["T1", "T2"]);
    assert_eq!(
        output.findings[0].witness_schedule.commit_order,
        ["T1", "T2"]
    );
    assert_eq!(output.aborted_transactions, ["T2"]);
}

#[test]
fn serializable_fixture_is_acyclic_and_output_is_deterministic() {
    let (schedule, output) = analyze_fixture(include_str!("fixtures/serializable.jsonl"));

    assert_eq!(output.findings[0].classification, "serializable");
    assert_eq!(output.findings[0].cycle, Vec::<String>::new());
    assert_eq!(output.conflict_edges.len(), 1);
    assert_eq!(output.conflict_edges[0].from, "T1");
    assert_eq!(output.conflict_edges[0].to, "T2");
    assert_eq!(output.conflict_edges[0].kind, ConflictKind::WriteRead);
    assert_eq!(output.read_observations.len(), 1);
    let visible_version = output.read_observations[0]
        .visible_version
        .as_ref()
        .expect("T2 should see T1's committed version");
    assert_eq!(visible_version.writer, "T1");
    assert_eq!(visible_version.commit_sequence, Some(1));
    assert_eq!(output.findings[0].witness_schedule, schedule);

    let first = serde_json::to_string(&analyze(&schedule).unwrap()).unwrap();
    let second = serde_json::to_string(&analyze(&schedule).unwrap()).unwrap();
    assert_eq!(first, second);
}
