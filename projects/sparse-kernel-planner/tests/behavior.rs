use sparse_kernel_planner::{Layout, Operation, Strategy, Workload};

fn workload(json: &str) -> Workload { serde_json::from_str(json).unwrap() }
const BASE: &str = r#"{"id":"case","operation":"spmv","layout":"csr","rows":10,"columns":20,"nnz":50,"value_bytes":4,"index_bytes":4,"row_length_cv":0.2,"sorted_indices":true,"hardware":{"memory_bandwidth_bytes_per_s":1000000000,"compute_flops_per_s":1000000000,"launch_latency_ns":1000,"max_allocation_bytes":1000000}}"#;

#[test]
fn chooses_feasible_strategy_and_accounts_csr_indices() {
    let plan = workload(BASE).plan().unwrap();
    assert_eq!(plan.selected, Some(Strategy::RowWise));
    assert_eq!(plan.candidates[0].index_bytes, 4 * (50 + 11));
    assert_eq!(plan.candidates.iter().filter(|candidate| candidate.feasible).count(), 2);
    assert!(plan.candidates.iter().any(|candidate| !candidate.feasible && candidate.limiting_factor == "layout incompatible"));
}

#[test]
fn empty_case_is_valid_and_dense_over_capacity_is_rejected() {
    let empty = BASE.replace("\"nnz\":50", "\"nnz\":0");
    let result = workload(&empty).plan().unwrap();
    assert_eq!(result.selected, Some(Strategy::RowWise));
    let dense = BASE.replace("\"nnz\":50", "\"nnz\":201");
    assert!(workload(&dense).plan().unwrap_err().contains("nnz exceeds"));
}

#[test]
fn infeasible_resource_and_malformed_input_are_reported() {
    let constrained = BASE.replace("\"max_allocation_bytes\":1000000", "\"max_allocation_bytes\":1");
    let plan = workload(&constrained).plan().unwrap();
    assert_eq!(plan.selected, None);
    assert!(plan.candidates.iter().all(|candidate| candidate.estimated_ns.is_none()));
    assert!(serde_json::from_str::<Workload>(&BASE.replace("\"index_bytes\":4,", "\"index_bytes\":3,")).unwrap().plan().unwrap_err().contains("index_bytes"));
}

#[test]
fn coo_plan_has_atomic_and_merge_candidates() {
    let coo = BASE.replace("\"layout\":\"csr\"", "\"layout\":\"coo\"");
    let plan = workload(&coo).plan().unwrap();
    assert_eq!(plan.candidates[0].strategy, Strategy::CooAtomic);
    assert_eq!(plan.candidates[0].index_bytes, 50 * 8);
    assert_eq!(workload(BASE).layout, Layout::Csr);
    assert_eq!(workload(BASE).operation, Operation::Spmv);
}
