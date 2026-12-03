use gpu_operator_fusion_analyzer::{analyze, model::Program};

const LEGAL: &str = include_str!("../fixtures/legal-chain.json");
const INCOMPATIBLE_LAYOUT: &str = include_str!("../fixtures/incompatible-layouts.json");
const REDUCTION: &str = include_str!("../fixtures/rejected-boundaries.json");
const ALIASED_WRITE: &str = include_str!("../fixtures/aliased-writes.json");
const SHAPE_MISMATCH: &str = include_str!("../fixtures/shape-mismatch.json");
const SYNCHRONIZATION_BARRIER: &str = include_str!("../fixtures/synchronization-barrier.json");

fn report(fixture: &str) -> gpu_operator_fusion_analyzer::AnalysisReport {
    let program: Program = serde_json::from_str(fixture).unwrap();
    analyze(&program).unwrap()
}

#[test]
fn pointwise_broadcast_chain_has_accounted_savings_and_stable_json() {
    let first = report(LEGAL);
    let second = report(LEGAL);
    assert_eq!(first.candidates.len(), 3);
    let candidate = &first.candidates[0];
    let cost = &candidate.cost;
    assert_eq!(candidate.operators, ["add_bias", "activation", "scale"]);
    assert_eq!(cost.unfused_global_memory_bytes, 896);
    assert_eq!(cost.fused_global_memory_bytes, 384);
    assert_eq!(cost.intermediate_materialization_bytes, 512);
    assert_eq!(cost.global_memory_bytes_saved, 512);
    assert_eq!(
        cost.unfused_global_memory_bytes - cost.fused_global_memory_bytes,
        cost.global_memory_bytes_saved
    );
    assert_eq!(
        cost.global_memory_bytes_saved,
        cost.intermediate_materialization_bytes
    );
    assert!(cost.fused_global_memory_bytes <= cost.unfused_global_memory_bytes);
    assert_eq!(
        (
            cost.launches_before,
            cost.launches_after,
            cost.launches_saved
        ),
        (3, 1, 2)
    );
    assert_eq!(cost.estimated_peak_live_values_per_thread, 3);
    assert_eq!(
        cost.register_pressure_risk,
        gpu_operator_fusion_analyzer::RegisterPressureRisk::Low
    );
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert_eq!(first.candidates[1].operators, ["activation", "scale"]);
    assert_eq!(first.candidates[1].cost.global_memory_bytes_saved, 256);
    assert_eq!(first.candidates[2].operators, ["add_bias", "activation"]);
    assert_eq!(first.candidates[2].cost.global_memory_bytes_saved, 256);
}

#[test]
fn incompatible_layouts_are_explained() {
    let result = report(INCOMPATIBLE_LAYOUT);
    assert!(result.candidates.is_empty());
    assert!(result.rejected_combinations[0]
        .reasons
        .iter()
        .any(|reason| reason.code == "incompatible_layout"));
}

#[test]
fn reductions_are_reported_as_fusion_boundaries() {
    let result = report(REDUCTION);
    assert!(result.candidates.is_empty());
    assert!(result.rejected_combinations.iter().any(|rejection| {
        rejection.producer == "producer"
            && rejection.consumer == "reduce_rows"
            && rejection
                .reasons
                .iter()
                .any(|reason| reason.code == "reduction_boundary")
    }));
}

#[test]
fn aliased_writes_are_rejected_with_a_specific_reason() {
    let result = report(ALIASED_WRITE);
    assert!(result.candidates.is_empty());
    assert!(result.rejected_combinations[0]
        .reasons
        .iter()
        .any(|reason| reason.code == "aliased_write"));
}

#[test]
fn pointwise_shape_mismatch_rejects_the_dependent_edge() {
    let result = report(SHAPE_MISMATCH);
    assert!(result.candidates.is_empty());
    assert!(result.rejected_combinations[0]
        .reasons
        .iter()
        .any(|reason| reason.code == "shape_mismatch"));
}

#[test]
fn synchronization_barriers_are_reported_as_boundaries() {
    let result = report(SYNCHRONIZATION_BARRIER);
    assert!(result.candidates.is_empty());
    assert!(result.rejected_combinations[0]
        .reasons
        .iter()
        .any(|reason| reason.code == "synchronization_barrier"));
}
