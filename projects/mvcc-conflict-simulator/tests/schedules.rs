use mvcc_conflict_simulator::*;
use std::collections::BTreeMap;

fn tx(id: &str, operations: Vec<Operation>) -> Transaction {
    Transaction {
        id: id.into(),
        operations,
    }
}
fn initial() -> BTreeMap<String, i64> {
    [("a".into(), 1), ("b".into(), 1)].into_iter().collect()
}
fn schedule(transactions: Vec<Transaction>) -> Schedule {
    Schedule {
        transactions,
        commit_order: CommitOrder::Schedule,
        conflict_policy: ConflictPolicy::AbortLaterWriter,
    }
}

#[test]
fn serial_execution_commits_and_replays_identically() {
    let input = schedule(vec![
        tx(
            "one",
            vec![Operation::Write {
                key: "a".into(),
                value: 2,
            }],
        ),
        tx("two", vec![Operation::Read { key: "a".into() }]),
    ]);
    let first = input.execute(initial()).unwrap();
    let second = input.execute(initial()).unwrap();
    assert_eq!(first, second);
    assert!(first.anomalies.is_empty());
    assert!(first
        .statuses
        .values()
        .all(|status| matches!(status, TxStatus::Committed { .. })));
    assert_eq!(first.snapshots["two"].values["a"], 1);
}

#[test]
fn concurrent_writers_report_conflict_with_stable_evidence() {
    let input = schedule(vec![
        tx(
            "left",
            vec![Operation::Write {
                key: "a".into(),
                value: 2,
            }],
        ),
        tx(
            "right",
            vec![Operation::Write {
                key: "a".into(),
                value: 3,
            }],
        ),
    ]);
    let first = input.execute(initial()).unwrap();
    assert_eq!(first, input.execute(initial()).unwrap());
    assert!(matches!(first.statuses["left"], TxStatus::Committed { .. }));
    assert!(matches!(first.statuses["right"], TxStatus::Aborted { .. }));
    assert_eq!(first.anomalies.len(), 1);
    assert_eq!(first.anomalies[0].kind, AnomalyKind::WriteWrite);
    assert!(first.anomalies[0].evidence[0].contains("left committed a newer version of a"));
}

#[test]
fn disjoint_writes_with_mutually_dependent_reads_report_write_skew() {
    let predicate = |keys: Vec<String>| Operation::Assert {
        predicate: Predicate::SumAtMost { keys, value: 1 },
    };
    let input = schedule(vec![
        tx(
            "doctor-a",
            vec![
                predicate(vec!["a".into(), "b".into()]),
                Operation::Write {
                    key: "a".into(),
                    value: 0,
                },
            ],
        ),
        tx(
            "doctor-b",
            vec![
                predicate(vec!["a".into(), "b".into()]),
                Operation::Write {
                    key: "b".into(),
                    value: 0,
                },
            ],
        ),
    ]);
    let first = input.execute(initial()).unwrap();
    assert_eq!(first, input.execute(initial()).unwrap());
    assert!(first
        .statuses
        .values()
        .all(|status| matches!(status, TxStatus::Committed { .. })));
    assert_eq!(first.anomalies.len(), 1);
    assert_eq!(first.anomalies[0].kind, AnomalyKind::WriteSkew);
    assert_eq!(first.anomalies[0].predicates.len(), 2);
}

#[test]
fn seeded_schedule_generation_is_repeatable() {
    let mut first = SeededGenerator::new(42);
    let mut second = SeededGenerator::new(42);
    assert_eq!(
        first.schedule(8, 3, 4).transactions,
        second.schedule(8, 3, 4).transactions
    );
}
