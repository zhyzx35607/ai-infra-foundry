use prefix_cache_locality_simulator::{
    capacity_sweep, read_trace, simulate, synthetic, OutcomeKind, Policy,
};
use std::io::Cursor;

#[test]
fn ordered_trace_checks_lru_hits_and_eviction_accounting() {
    let input = "{\"id\":\"a\",\"arrival\":1,\"tokens\":[\"x\",\"y\"]}\n{\"id\":\"b\",\"arrival\":2,\"tokens\":[\"z\"]}\n{\"id\":\"c\",\"arrival\":3,\"tokens\":[\"x\",\"y\"]}\n";
    let trace = read_trace(Cursor::new(input), 10).unwrap();
    let metrics = simulate(&trace, 3, Policy::Lru).unwrap();
    assert_eq!(
        (
            metrics.hits,
            metrics.misses,
            metrics.evictions,
            metrics.evicted_tokens
        ),
        (1, 2, 1, 1)
    );
    assert_eq!(metrics.outcomes[2].kind, OutcomeKind::Hit);
    assert_eq!(metrics.reused_tokens, 2);
    assert_eq!(metrics.peak_tokens, 3);
}

#[test]
fn admission_policy_bypasses_singletons_and_seeded_sweeps_repeat() {
    let trace = vec![
        req("a", 0, &["rare"]),
        req("b", 1, &["common", "tail"]),
        req("c", 2, &["common", "tail"]),
        req("d", 3, &["common", "tail"]),
    ];
    let admitted = simulate(&trace, 4, Policy::AdmissionAware).unwrap();
    assert_eq!(admitted.outcomes[0].kind, OutcomeKind::Bypassed);
    assert_eq!(
        (admitted.hits, admitted.misses, admitted.bypassed),
        (2, 1, 1)
    );
    let generated = synthetic(128, 91).unwrap();
    let capacities = [0, 8, 16, 32, 64, 128];
    let first = capacity_sweep(&generated, &capacities, Policy::Lru).unwrap();
    let second = capacity_sweep(&generated, &capacities, Policy::Lru).unwrap();
    assert_eq!(first, second);
    assert!(first
        .windows(2)
        .all(|w| w[0].final_tokens <= w[0].capacity_tokens
            && w[1].final_tokens <= w[1].capacity_tokens));
    assert!(first
        .windows(2)
        .all(|w| w[0].peak_tokens <= w[1].peak_tokens));
}

fn req(id: &str, arrival: u64, tokens: &[&str]) -> prefix_cache_locality_simulator::Request {
    prefix_cache_locality_simulator::Request {
        id: id.into(),
        arrival,
        tokens: tokens.iter().map(|s| (*s).into()).collect(),
        prompt_tokens: None,
    }
}
