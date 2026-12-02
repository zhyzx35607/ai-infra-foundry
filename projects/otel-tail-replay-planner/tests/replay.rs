use otel_tail_replay_planner::{parse_jsonl, replay, sweep, Config, Policy, Rule, Sweep};

#[test]
fn reports_bounded_sampling_exemplar_loss_and_is_stable() {
    let input = include_str!("../fixtures/workload.jsonl");
    let spans = parse_jsonl(input.as_bytes()).unwrap();
    let policy = Policy {
        name: "test".into(),
        rules: vec![Rule::Error, Rule::MinLatency(500_000_000)],
        require_all: false,
    };
    let config = Config {
        capacity_bytes: 256,
        decision_window_ns: 100_000_000,
    };
    let first = replay(&spans, &policy, &config);
    let second = replay(&spans, &policy, &config);
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap()
    );
    assert_eq!(first.input_spans, 4);
    assert_eq!(first.input_exemplars, 3);
    assert_eq!(first.sampled_traces, 2);
    assert!(first.evicted_traces > 0);
    assert_eq!(first.orphaned_exemplars, 1);
}

#[test]
fn composable_rules_and_sweeps_report_eviction_and_retention_metrics() {
    let spans = parse_jsonl(include_str!("../fixtures/workload.jsonl").as_bytes()).unwrap();
    let policy = Policy {
        name: "composite".into(),
        rules: vec![Rule::Error, Rule::MinLatency(500_000_000)],
        require_all: true,
    };
    let results = sweep(
        &spans,
        &policy,
        &Sweep {
            capacities_bytes: vec![128, 512],
            decision_windows_ns: vec![15_000_000, 100_000_000],
            latency_thresholds_ns: vec![500_000_000, 1_000_000_000],
        },
    );
    assert_eq!(results.reports.len(), 8);
    let tight = &results.reports[0];
    assert!(tight.evicted_traces > 0);
    assert!(tight.orphaned_exemplars > 0);
    assert_eq!(
        tight.eviction_causes.values().sum::<usize>(),
        tight.sampled_traces + tight.dropped_traces
    );
    assert!(tight.yield_percent <= 100.0);
    assert_eq!(tight.sampled_latency_ns_max, 900_000_000);
    assert!(tight.memory_bytes_processed > 0);
    assert!(results.reports[4].window_expired_traces > 0);
}
