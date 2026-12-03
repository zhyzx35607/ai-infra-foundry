use attention_kernel_planner::{DType, Hardware, PlannerInput, Workload};

fn input(sequence: u32, causal: bool) -> PlannerInput {
    PlannerInput {
        schema_version: 1,
        workload: Workload {
            id: "boundary".into(),
            batch: 2,
            sequence,
            heads: 4,
            head_dim: 64,
            dtype: DType::F16,
            causal,
        },
        hardware: Hardware {
            sm_count: 80,
            warp_width: 32,
            max_threads_per_block: 1024,
            max_threads_per_sm: 2048,
            max_blocks_per_sm: 16,
            max_shared_memory_per_block_bytes: 96 * 1024,
            shared_memory_per_sm_bytes: 164 * 1024,
            registers_per_sm: 65_536,
            max_registers_per_thread: 255,
            memory_bandwidth_bytes_per_s: 1_000_000_000_000,
            compute_flops_per_s: 100_000_000_000_000,
            launch_latency_ns: 5_000,
        },
    }
}

#[test]
fn validation_and_arithmetic_boundaries_are_reported() {
    let mut invalid = input(1, false);
    invalid.workload.sequence = 0;
    assert!(invalid.plan().unwrap_err().contains("must be positive"));

    let mut overflowing = input(u32::MAX, false);
    overflowing.workload.batch = u32::MAX;
    overflowing.workload.heads = u32::MAX;
    overflowing.workload.head_dim = u32::MAX;
    assert!(overflowing.plan().unwrap_err().contains("overflow"));
}

#[test]
fn oversized_tiles_are_rejected_with_resource_diagnostics() {
    let mut constrained = input(257, false);
    constrained.hardware.max_shared_memory_per_block_bytes = 1_024;
    constrained.hardware.shared_memory_per_sm_bytes = 1_024;
    let plan = constrained.plan().unwrap();
    assert!(plan.selected.is_none());
    assert!(plan.candidates.iter().all(|candidate| !candidate.feasible));
    assert!(plan.candidates.iter().any(|candidate| candidate
        .rejection_reasons
        .iter()
        .any(|reason| reason.contains("shared memory"))));
}

#[test]
fn causal_pairs_reduce_work_and_repeated_sweeps_select_identically() {
    let dense = input(33, false).plan().unwrap();
    let causal_input = input(33, true);
    let causal = causal_input.plan().unwrap();
    let expected_causal_pairs = 2_u128 * 4 * 33 * 34 / 2;
    let expected_dense_pairs = 2_u128 * 4 * 33 * 33;
    assert_eq!(causal.candidates[0].useful_pairs, expected_causal_pairs);
    assert_eq!(dense.candidates[0].useful_pairs, expected_dense_pairs);
    assert!(causal.candidates[0].launch_ctas < dense.candidates[0].launch_ctas);
    assert!(causal.candidates[0].padded_pairs < dense.candidates[0].padded_pairs);
    assert_eq!(causal.selected, causal_input.plan().unwrap().selected);
    assert_eq!(causal.candidates, causal_input.plan().unwrap().candidates);
}

#[test]
fn single_token_causal_workload_has_one_useful_pair_per_head() {
    let plan = input(1, true).plan().unwrap();
    assert_eq!(plan.candidates[0].useful_pairs, 8);
    assert!(plan.candidates[0].padded_pairs >= plan.candidates[0].useful_pairs);
    assert_eq!(plan.candidates[0].global_scratch_bytes, 0);
}
