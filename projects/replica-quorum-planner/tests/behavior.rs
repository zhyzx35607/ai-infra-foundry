use replica_quorum_planner::{
    simulate, Cluster, FaultState, Operation, OperationKind, Outcome, Policy, Replica,
};
use std::collections::BTreeSet;
fn cluster() -> Cluster {
    Cluster {
        replicas: vec![
            Replica {
                id: "a".into(),
                latency_ms: 2,
                zone: "x".into(),
            },
            Replica {
                id: "b".into(),
                latency_ms: 4,
                zone: "y".into(),
            },
            Replica {
                id: "c".into(),
                latency_ms: 8,
                zone: "z".into(),
            },
        ],
    }
}
fn op(kind: OperationKind) -> Operation {
    Operation {
        kind,
        key: "k".into(),
        value_version: 1,
    }
}
#[test]
fn quorum_then_partition_failure_and_repair() {
    let c = cluster();
    let p = Policy {
        read_quorum: 2,
        write_quorum: 2,
        timeout_ms: 10,
    };
    let rows = simulate(
        &c,
        &p,
        &[op(OperationKind::Write), op(OperationKind::Read)],
        &FaultState::default(),
    )
    .unwrap();
    assert!(matches!(rows[0].outcome, Outcome::Completed));
    assert!(matches!(rows[1].outcome, Outcome::Completed));
    let mut f = FaultState::default();
    f.partitions.push(BTreeSet::from(["a".to_string()]));
    let failed = simulate(&c, &p, &[op(OperationKind::Read)], &f).unwrap();
    assert!(matches!(failed[0].outcome, Outcome::Unavailable));
}
