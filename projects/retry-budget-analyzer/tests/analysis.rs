use retry_budget_analyzer::{analyze, simulate, Backoff, Config, Policy, Service};
use std::collections::BTreeMap;

fn service(attempts: Option<u64>, attempt_ms: f64, calls: &[&str]) -> Service {
    Service {
        policy: Policy {
            max_attempts: attempts,
            backoff: Backoff {
                base_ms: 10.0,
                multiplier: 2.0,
                max_ms: 30.0,
                jitter_ms: [0.0, 0.0],
            },
            deadline_ms: Some(100.0),
        },
        attempt_ms,
        calls: calls.iter().map(|name| (*name).into()).collect(),
    }
}

#[test]
fn nested_call_graph_multiplies_attempts_and_sums_worst_case_delay() {
    let config = Config {
        root: "front".into(),
        services: BTreeMap::from([
            (
                "front".into(),
                Service {
                    policy: Policy {
                        deadline_ms: Some(60.0),
                        ..service(Some(2), 5.0, &["store"]).policy
                    },
                    ..service(Some(2), 5.0, &["store"])
                },
            ),
            ("store".into(), service(Some(3), 7.0, &[])),
        ]),
    };
    let report = analyze(&config);
    assert_eq!(
        report.services["store"].delay_schedule_ms.as_deref(),
        Some(&[10.0, 20.0][..])
    );
    assert_eq!(report.paths[0].amplification, Some(6));
    assert_eq!(report.paths[0].worst_case_ms, Some(71.0));
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "deadline_overrun" && d.service == "front"));
}

#[test]
fn unbounded_and_invalid_policies_are_diagnosed_and_simulation_is_reproducible() {
    let config = Config {
        root: "root".into(),
        services: BTreeMap::from([
            ("root".into(), service(None, 1.0, &[])),
            (
                "child".into(),
                Service {
                    policy: Policy {
                        max_attempts: Some(2),
                        backoff: Backoff {
                            jitter_ms: [4.0, 2.0],
                            ..service(Some(2), 1.0, &[]).policy.backoff
                        },
                        ..service(Some(2), 1.0, &[]).policy
                    },
                    attempt_ms: 1.0,
                    calls: vec![],
                },
            ),
        ]),
    };
    let report = analyze(&config);
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "unbounded_amplification"));
    assert!(analyze(&config)
        .diagnostics
        .iter()
        .any(|d| d.code == "invalid_jitter_bounds"));
    let policy = &service(Some(4), 2.0, &[]).policy;
    let first = simulate(policy, 40, 91);
    assert_eq!(first, simulate(policy, 40, 91));
    assert!(first
        .delays_ms
        .iter()
        .flatten()
        .all(|d| *d >= 10.0 && *d <= 34.0));
}
