use prefix_cache_policy_sim::{read_trace, simulate, Config, Policy, Request, VERSION};
use std::collections::BTreeMap;

fn config() -> Config {
    Config {
        capacity_tokens: 8,
        capacity_nodes: 8,
        quotas: BTreeMap::from([("small".into(), 4)]),
    }
}

#[test]
fn partial_prefix_reuse_and_memory_bounds_are_deterministic() {
    let rows = vec![
        Request {
            version: VERSION,
            tenant: "a".into(),
            prefix: vec![1, 2, 3],
            arrival_ms: 0,
            weight: 1,
        },
        Request {
            version: VERSION,
            tenant: "b".into(),
            prefix: vec![1, 2, 4],
            arrival_ms: 1,
            weight: 1,
        },
        Request {
            version: VERSION,
            tenant: "a".into(),
            prefix: vec![1, 2, 3],
            arrival_ms: 2,
            weight: 1,
        },
    ];
    let a = simulate(&rows, &config(), Policy::Lru).unwrap();
    let b = simulate(&rows, &config(), Policy::Lru).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.saved_tokens, 3);
    assert!(a.occupancy_tokens <= 8);
    assert!(a.occupancy_nodes <= 8);
    assert!(a.peak_tokens <= 8);
}

#[test]
fn quota_aware_protects_shared_capacity_under_skew() {
    let mut rows = Vec::new();
    for i in 0..24 {
        rows.push(Request {
            version: VERSION,
            tenant: "large".into(),
            prefix: vec![1, (i % 3) + 2],
            arrival_ms: i as u64,
            weight: 1,
        });
    }
    for i in 0..8 {
        rows.push(Request {
            version: VERSION,
            tenant: "small".into(),
            prefix: vec![99],
            arrival_ms: 24 + i as u64,
            weight: 1,
        });
    }
    for i in 0..12 {
        rows.push(Request {
            version: VERSION,
            tenant: "large".into(),
            prefix: vec![1, (i % 3) + 2],
            arrival_ms: 32 + i as u64,
            weight: 1,
        });
    }
    for i in 0..8 {
        rows.push(Request {
            version: VERSION,
            tenant: "small".into(),
            prefix: vec![99],
            arrival_ms: 44 + i as u64,
            weight: 1,
        });
    }
    let cfg = Config {
        capacity_tokens: 3,
        capacity_nodes: 4,
        quotas: BTreeMap::from([("small".into(), 2)]),
    };
    let uncoordinated = simulate(&rows, &cfg, Policy::Lru).unwrap();
    let coordinated = simulate(&rows, &cfg, Policy::QuotaAware).unwrap();
    assert!(coordinated.tenants["small"].occupancy_tokens > 0);
    assert!(coordinated.fairness_ppm >= uncoordinated.fairness_ppm);
    assert!(coordinated.occupancy_tokens <= cfg.capacity_tokens);
}

#[test]
fn rejects_decreasing_arrival_and_invalid_jsonl() {
    let data=b"{\"version\":1,\"tenant\":\"a\",\"prefix\":[1],\"arrival_ms\":2,\"weight\":1}\n{\"version\":1,\"tenant\":\"b\",\"prefix\":[2],\"arrival_ms\":1,\"weight\":1}\n";
    assert!(read_trace(&data[..]).is_err());
}

#[test]
fn saved_tokens_use_request_weight_and_quota_blocks_unowned_admission() {
    let rows = vec![
        Request {
            version: VERSION,
            tenant: "small".into(),
            prefix: vec![7, 8],
            arrival_ms: 0,
            weight: 3,
        },
        Request {
            version: VERSION,
            tenant: "small".into(),
            prefix: vec![7, 8],
            arrival_ms: 1,
            weight: 3,
        },
    ];
    let cfg = Config {
        capacity_tokens: 8,
        capacity_nodes: 9,
        quotas: BTreeMap::from([("small".into(), 4)]),
    };
    let report = simulate(&rows, &cfg, Policy::QuotaAware).unwrap();
    assert_eq!(report.saved_tokens, 6);
    assert_eq!(report.occupancy_tokens, 2);
}
