use quantized_kernel_dispatch::{plan, BenchmarkInput, Policy};
use std::fs;

#[derive(serde::Deserialize)]
struct Cases {
    workloads: Vec<quantized_kernel_dispatch::Workload>,
    candidates: Vec<quantized_kernel_dispatch::KernelCapability>,
}

#[test]
fn fixture_cases_are_explainable_and_repeatable() {
    let cases: Cases =
        serde_json::from_slice(&fs::read("tests/fixtures/cases.json").unwrap()).unwrap();
    let policy = Policy {
        name: "fixture".into(),
        workspace_weight: 0.0,
    };
    let supported = plan(&cases.workloads[0], &cases.candidates, &policy);
    assert_eq!(supported.selected_kernel.as_deref(), Some("fast"));
    assert_eq!(
        serde_json::to_vec(&supported).unwrap(),
        serde_json::to_vec(&plan(&cases.workloads[0], &cases.candidates, &policy)).unwrap()
    );
    let ambiguous = plan(&cases.workloads[1], &cases.candidates, &policy);
    assert_eq!(ambiguous.selected_kernel.as_deref(), Some("fast"));
    let impossible = plan(&cases.workloads[2], &cases.candidates, &policy);
    assert_eq!(impossible.selected_kernel, None);
    assert!(impossible
        .trace
        .iter()
        .all(|item| !item.accepted && !item.rejection_reasons.is_empty()));
    assert!(impossible
        .trace
        .iter()
        .flat_map(|item| &item.rejection_reasons)
        .any(|reason| reason.contains("format")));
    assert!(impossible
        .trace
        .iter()
        .flat_map(|item| &item.rejection_reasons)
        .any(|reason| reason.contains("multiple")));
}

#[test]
fn benchmark_input_round_trips_and_compares_policies() {
    let input: BenchmarkInput =
        serde_json::from_slice(&fs::read("benches/shape-buckets.json").unwrap()).unwrap();
    let report = quantized_kernel_dispatch::compare(&input);
    assert_eq!(report.results.len(), 2);
    assert_ne!(
        report.results[0].weighted_cost,
        report.results[1].weighted_cost
    );
    assert_eq!(input.buckets.len(), 3);
    let _ = plan(
        &input.buckets[0].workload,
        &input.candidates,
        &input.policies[0],
    );
}
