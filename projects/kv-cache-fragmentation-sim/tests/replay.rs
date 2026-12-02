use kv_cache_fragmentation_sim::{replay, seeded_requests, Admission, Config, Policy, Request};

fn req(id: &str, arrival: u64, tokens: u64, lifetime: u64) -> Request {
    Request { id: id.into(), arrival, prompt_tokens: tokens, generation_tokens: 0, tokens_per_tick: 1, lifetime }
}

#[test]
fn deterministic_replay_exposes_contiguous_external_fragmentation() {
    let workload = vec![req("a", 0, 4, 1), req("b", 0, 4, 100), req("c", 0, 4, 100), req("d", 0, 4, 1), req("e", 4, 8, 100)];
    let contiguous = Config { version: 1, capacity_tokens: 16, block_tokens: 4, policy: Policy::Contiguous };
    let paged = Config { policy: Policy::Paged, ..contiguous.clone() };
    let first = replay(&contiguous, workload.clone()).unwrap();
    let second = replay(&contiguous, workload.clone()).unwrap();
    let paged_metrics = replay(&paged, workload).unwrap();
    assert_eq!(first.trace, second.trace);
    assert_eq!(first.allocation_failures, 1);
    assert_eq!(first.outcomes.last().unwrap().admission, Admission::RejectedCapacity);
    assert_eq!(paged_metrics.allocation_failures, 0);
    assert_eq!(paged_metrics.outcomes.last().unwrap().admission, Admission::Admitted);
}

#[test]
fn seeded_workload_and_serialized_metrics_are_reproducible() {
    let config = Config { version: 1, capacity_tokens: 512, block_tokens: 8, policy: Policy::Paged };
    let requests = seeded_requests(991, 20);
    let a = replay(&config, requests.clone()).unwrap();
    let b = replay(&config, seeded_requests(991, 20)).unwrap();
    assert_eq!(serde_json::to_string(&a).unwrap(), serde_json::to_string(&b).unwrap());
}
