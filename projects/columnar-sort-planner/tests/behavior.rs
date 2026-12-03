use columnar_sort_planner::{Input, Strategy, SweepInput};

fn input(rows: u64, k: u64, budget: u64) -> Input {
    serde_json::from_value(serde_json::json!({
        "workload": {"id":"fixture", "rows":rows, "key_bytes":8, "null_rate":0.1, "k":k, "memory_budget_bytes":budget},
        "hardware": {"memory_bandwidth_bytes_per_s":10000000000_u64, "compare_cost_ns":1.0}
    })).unwrap()
}

#[test]
fn strategy_costs_and_budget_accounting_are_consistent() {
    let tiny_k = input(100_000, 1, 20_000_000).plan().unwrap();
    assert_eq!(tiny_k.chosen_strategy, Strategy::HeapTopK);
    let all_k = input(100_000, 99_000, 20_000_000).plan().unwrap();
    assert_eq!(all_k.chosen_strategy, Strategy::FullSort);
    let constrained = input(100_000, 1, 10).plan().unwrap();
    assert_eq!(constrained.chosen_strategy, Strategy::HeapTopK);
    assert!(constrained.candidates.iter().all(|candidate| !candidate.budget_fits));
    assert!(constrained.candidates.iter().all(|candidate| candidate.spill_risk > 0.0));
    for candidate in &tiny_k.candidates {
        assert!(candidate.estimated_comparisons > 0.0);
        assert!(candidate.memory_movement_bytes > 0);
        assert_eq!(candidate.budget_fits, candidate.budget_required_bytes <= 20_000_000);
        assert!((0.0..=1.0).contains(&candidate.spill_risk));
    }
}

#[test]
fn sweep_covers_constrained_memory_and_is_deterministic() {
    let sweep: SweepInput = serde_json::from_value(serde_json::json!({
        "base": {"workload":{"id":"sweep", "rows":10000,"key_bytes":8,"null_rate":0.0,"k":1,"memory_budget_bytes":1000}, "hardware":{"memory_bandwidth_bytes_per_s":1000000000,"compare_cost_ns":1.0}},
        "row_counts":[10000],"key_widths":[8],"null_rates":[0.0],"k_values":[1,9999],"memory_budgets":[1000000,1000]
    })).unwrap();
    let first = sweep.plans().unwrap();
    let second = sweep.plans().unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 4);
    assert!(first.iter().any(|plan| plan.candidates.iter().all(|candidate| !candidate.budget_fits) && plan.explanation.contains("No strategy fits")));
    assert!(first.iter().all(|plan| plan.candidates.iter().all(|candidate| candidate.estimated_cost_ns.is_finite())));
}

#[test]
fn invalid_domain_inputs_are_rejected() {
    assert!(input(0, 1, 100).plan().unwrap_err().contains("rows"));
    assert!(input(10, 11, 100).plan().unwrap_err().contains("k"));
    assert!(input(10, 1, 0).plan().unwrap_err().contains("memory_budget"));
}
