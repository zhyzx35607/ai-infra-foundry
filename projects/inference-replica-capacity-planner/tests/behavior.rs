use inference_replica_capacity_planner::{plan, WorkloadSpec};
use std::fs;

fn fixture() -> WorkloadSpec {
    serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/baseline.json"
        ))
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn trace_and_placement_are_seed_deterministic_and_conserve_demand() {
    let spec = fixture();
    let first = plan(&spec).unwrap();
    let second = plan(&spec).unwrap();
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert!(first.baseline.intervals.iter().all(|i| i.demand_conserved));
    assert_eq!(
        first.baseline.offered_requests,
        first.baseline.served_requests + first.baseline.unmet_requests
    );
}

#[test]
fn replica_loss_reports_unmet_demand_explicitly() {
    let mut spec = fixture();
    spec.arrival_rate_per_second = 10.0;
    let report = plan(&spec).unwrap();
    let failed = report
        .failures
        .iter()
        .find(|s| s.failed_domain.as_deref() == Some("zone-a"))
        .unwrap();
    assert!(failed.unmet_requests > 0);
    assert!(!failed.feasible);
    assert!(failed.intervals.iter().any(|i| i.unmet_requests > 0));
}
