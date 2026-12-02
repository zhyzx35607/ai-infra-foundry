use timeseries_retention_planner::{plan, Aggregation, Scenario, Tier};

fn scenario() -> Scenario {
    Scenario { name:"demo".into(), series:2, horizon_seconds:10_000, late_data_seconds:30, tiers:vec![
        Tier { name:"raw".into(), resolution_seconds:10, retention_seconds:3_610, aggregation:Aggregation::Raw, bytes_per_sample:16, fixed_bytes_per_series:8 },
        Tier { name:"hourly".into(), resolution_seconds:60, retention_seconds:10_000, aggregation:Aggregation::Mean, bytes_per_sample:8, fixed_bytes_per_series:4 },
    ] }
}

#[test]
fn counts_transitions_late_data_and_alignment() {
    let p = plan(&scenario()).unwrap();
    assert_eq!(p.tiers[0].retained_samples_per_series, 361);
    assert_eq!(p.tiers[1].retained_samples_per_series, 107);
    assert!(!p.transitions[0].aligned);
    assert_eq!(p.transitions[0].late_data_seconds, 30);
    assert!(p.diagnostics.iter().any(|d| d.contains("unaligned")));
}

#[test]
fn rejects_contradictory_resolution_order() {
    let mut s = scenario();
    s.tiers.swap(0, 1);
    assert!(plan(&s).unwrap_err().contains("strictly increasing"));
}
