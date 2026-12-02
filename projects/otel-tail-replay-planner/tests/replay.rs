use otel_tail_replay_planner::{parse_jsonl, replay, Config, Policy, Rule};

#[test]
fn reports_bounded_sampling_exemplar_loss_and_is_stable() {
    let input = include_str!("../fixtures/workload.jsonl");
    let spans = parse_jsonl(input.as_bytes()).unwrap();
    let policy = Policy { name: "test".into(), rules: vec![Rule::Error, Rule::MinLatency(500_000_000)] };
    let config = Config { capacity_bytes: 256, decision_window_ns: 100_000_000 };
    let first = replay(&spans, &policy, &config);
    let second = replay(&spans, &policy, &config);
    assert_eq!(serde_json::to_vec(&first).unwrap(), serde_json::to_vec(&second).unwrap());
    assert_eq!(first.input_spans, 4);
    assert_eq!(first.input_exemplars, 3);
    assert_eq!(first.sampled_traces, 2);
    assert!(first.evicted_traces > 0);
    assert_eq!(first.orphaned_exemplars, 1);
}

