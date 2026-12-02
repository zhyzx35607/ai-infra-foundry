use resilience_state_machine::{replay, BreakerState, Event, Outcome, Policy};

fn policy() -> Policy {
    Policy {
        name: "seeded".into(),
        failure_threshold: 2,
        window_ms: 100,
        open_ms: 10,
        half_open_probes: 1,
        concurrency: 1,
        queue_limit: 1,
    }
}
fn events() -> Vec<Event> {
    [
        (0, "a", Outcome::Failure),
        (1, "b", Outcome::Timeout),
        (12, "c", Outcome::ProbeSuccess),
        (13, "d", Outcome::Success),
    ]
    .into_iter()
    .map(|(at_ms, id, outcome)| Event {
        at_ms,
        id: id.into(),
        duration_ms: 0,
        outcome,
    })
    .collect()
}

#[test]
fn replay_is_deterministic_and_recovers_through_probe() {
    let a = serde_json::to_vec(&replay(&policy(), &events())).unwrap();
    let b = serde_json::to_vec(&replay(&policy(), &events())).unwrap();
    assert_eq!(a, b);
    let report: serde_json::Value = serde_json::from_slice(&a).unwrap();
    assert_eq!(report["transitions"][0]["to"], "open");
    assert_eq!(report["transitions"][1]["to"], "half_open");
    assert_eq!(report["transitions"][2]["to"], "closed");
    assert!(report["max_admitted"].as_u64().unwrap() <= 2);
    assert_eq!(report["recovery_ms"], 12);
    let _ = BreakerState::Closed;
}

#[test]
fn reports_are_stable_and_bulkhead_capacity_is_bounded() {
    let p = Policy {
        name: "capacity".into(),
        failure_threshold: 9,
        window_ms: 50,
        open_ms: 5,
        half_open_probes: 1,
        concurrency: 2,
        queue_limit: 1,
    };
    let work: Vec<_> = (0..8)
        .map(|i| Event {
            at_ms: 0,
            id: format!("r{i}"),
            duration_ms: 10,
            outcome: Outcome::Success,
        })
        .collect();
    let first = serde_json::to_vec(&replay(&p, &work)).unwrap();
    let second = serde_json::to_vec(&replay(&p, &work)).unwrap();
    assert_eq!(first, second);
    let report: serde_json::Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(report["max_admitted"], 3);
    assert_eq!(report["rejected"], 5);
}

#[test]
fn failed_half_open_probe_reopens_and_limits_probes() {
    let p = Policy {
        name: "probe".into(),
        failure_threshold: 1,
        window_ms: 10,
        open_ms: 5,
        half_open_probes: 2,
        concurrency: 3,
        queue_limit: 0,
    };
    let work = vec![
        Event {
            at_ms: 0,
            id: "failure".into(),
            duration_ms: 0,
            outcome: Outcome::Failure,
        },
        Event {
            at_ms: 5,
            id: "probe-one".into(),
            duration_ms: 0,
            outcome: Outcome::ProbeFailure,
        },
        Event {
            at_ms: 6,
            id: "blocked".into(),
            duration_ms: 0,
            outcome: Outcome::Success,
        },
        Event {
            at_ms: 10,
            id: "probe-two".into(),
            duration_ms: 0,
            outcome: Outcome::ProbeSuccess,
        },
    ];
    let report = replay(&p, &work);
    assert_eq!(
        report.transitions.iter().map(|t| t.to).collect::<Vec<_>>(),
        vec![
            BreakerState::Open,
            BreakerState::HalfOpen,
            BreakerState::Open,
            BreakerState::HalfOpen
        ]
    );
    assert!(report
        .rejected_by
        .contains(&resilience_state_machine::RejectReason::CircuitOpen));
}
