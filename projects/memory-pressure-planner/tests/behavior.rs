use memory_pressure_planner::{simulate, Scenario, Workload};

fn scenario(
    working: Vec<u64>,
    cache: Vec<u64>,
    reclaim: f64,
    limit: u64,
    competitor: Vec<u64>,
) -> Scenario {
    let steps = working.len();
    Scenario {
        workloads: vec![Workload {
            name: "app".into(),
            memory_limit_bytes: limit,
            working_set_bytes: working,
            page_cache_bytes: cache,
            cache_reclaimability: reclaim,
        }],
        competing_demand_bytes: competitor,
        steps,
        reclaim_rate: 1.0,
        hysteresis_steps: 1,
        parent_limit_bytes: Some(limit),
    }
}

#[test]
fn fixture_classes_and_demand_monotonicity() {
    let ample = scenario(vec![300; 4], vec![100; 4], 1.0, 1000, vec![0; 4]);
    let cache = scenario(vec![800; 4], vec![400; 4], 1.0, 1000, vec![0; 4]);
    let over = scenario(vec![1200; 4], vec![0; 4], 1.0, 1000, vec![0; 4]);
    let burst = scenario(vec![700; 4], vec![0; 4], 1.0, 1000, vec![0, 0, 500, 0]);
    assert_eq!(simulate(&ample).risk_score, 0.0);
    assert_eq!(simulate(&cache).risk_score, 0.0);
    assert!(simulate(&over).risk_score > 0.0);
    assert_eq!(simulate(&burst).oom_risk_steps, vec![2]);
    let mut higher = ample.clone();
    higher.workloads[0].working_set_bytes = vec![1300; 4];
    assert!(simulate(&higher).risk_score >= simulate(&ample).risk_score);
    assert_eq!(simulate(&over).trace, simulate(&over).trace);
}

#[test]
fn invalid_series_and_reclaim_parameters_are_rejected() {
    let mut s = scenario(vec![1], vec![], 1.0, 10, vec![]);
    s.reclaim_rate = 1.5;
    assert!(!simulate(&s).valid);
}
