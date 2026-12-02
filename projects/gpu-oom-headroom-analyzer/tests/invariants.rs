use gpu_oom_headroom_analyzer::{estimate, scenario, InputConfig};
use std::collections::BTreeMap;

#[test]
fn fixture_components_sum_to_peak_and_more_concurrency_reduces_headroom() {
    let input: InputConfig =
        serde_json::from_str(include_str!("../fixtures/mixed-workloads.json")).unwrap();
    input.validate().unwrap();
    let baseline = BTreeMap::from([("chat-7b".to_owned(), 1), ("embedder".to_owned(), 1)]);
    let higher = BTreeMap::from([("chat-7b".to_owned(), 3), ("embedder".to_owned(), 2)]);
    let baseline_report = estimate(&input, &baseline).unwrap();
    let higher_report = estimate(&input, &higher).unwrap();

    for device in &baseline_report.devices {
        assert_eq!(
            device.peak_bytes,
            device.persistent_bytes
                + device.request_scaled_bytes
                + device.workspace_bytes
                + device.allocator_reserve_bytes
        );
    }
    assert_eq!(
        baseline_report.total_peak_bytes,
        baseline_report.persistent_bytes
            + baseline_report.request_scaled_bytes
            + baseline_report.workspace_bytes
            + baseline_report.allocator_reserve_bytes
    );
    assert_eq!(
        baseline_report.total_headroom_bytes,
        i128::from(baseline_report.total_capacity_bytes)
            - i128::from(baseline_report.total_peak_bytes)
    );
    for (before, after) in baseline_report.devices.iter().zip(&higher_report.devices) {
        assert!(after.headroom_bytes <= before.headroom_bytes);
    }
}

#[test]
fn validation_rejects_unknown_tensor_devices_and_duplicate_workloads() {
    let mut input: InputConfig =
        serde_json::from_str(include_str!("../fixtures/mixed-workloads.json")).unwrap();
    input.workloads[0].model_tensors[0].device_id = "missing".to_owned();
    input.workloads.push(input.workloads[0].clone());
    let errors = input.validate().unwrap_err().join(" ");
    assert!(errors.contains("unknown device"));
    assert!(errors.contains("duplicate workload id"));
}

#[test]
fn scenario_search_ranks_safe_combinations_and_explains_unsafe_ones() {
    let input: InputConfig =
        serde_json::from_str(include_str!("../fixtures/mixed-workloads.json")).unwrap();
    let report = scenario::analyze(&input, 10_000).unwrap();
    assert!(report.best_safe.is_some());
    assert!(report.scenarios.iter().any(|scenario| scenario.safe));
    assert!(report.scenarios.iter().any(|scenario| {
        !scenario.safe
            && !scenario.infeasibility.is_empty()
            && scenario
                .estimate
                .devices
                .iter()
                .any(|device| device.headroom_bytes < 0)
    }));
    assert!(!report.search_truncated);
}
