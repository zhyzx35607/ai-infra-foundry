use prefix_cache_policy_sim::{read_trace, simulate, Policy, Request, VERSION};
#[test]
fn deterministic_bounded_reuse_trace() {
    let rows: Vec<Request> = (0..24)
        .map(|i| Request {
            version: VERSION,
            prefix: format!("p{}", i % 3),
            tokens: 4,
            arrival_ms: i,
            weight: 1,
        })
        .collect();
    let a = simulate(&rows, 12, Policy::Lru).unwrap();
    let b = simulate(&rows, 12, Policy::Lru).unwrap();
    assert_eq!(a, b);
    assert!(a.occupancy_tokens <= a.capacity_tokens);
    assert!(a.hits > 0);
    assert!(a.reused_tokens > 0);
    let f = simulate(&rows, 12, Policy::Frequency).unwrap();
    assert_eq!(a.hits, f.hits);
}
#[test]
fn rejects_decreasing_arrival() {
    let data=b"{\"version\":1,\"prefix\":\"a\",\"tokens\":1,\"arrival_ms\":2,\"weight\":1}\n{\"version\":1,\"prefix\":\"b\",\"tokens\":1,\"arrival_ms\":1,\"weight\":1}\n";
    assert!(read_trace(&data[..]).is_err());
}
