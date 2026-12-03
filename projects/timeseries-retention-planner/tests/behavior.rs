use timeseries_retention_planner::{plan, Aggregation, Scenario, Tier};

fn scenario() -> Scenario {
    Scenario {
        name: "demo".into(),
        series: 2,
        horizon_seconds: 10_000,
        as_of_unix_seconds: 0,
        late_data_seconds: 30,
        tiers: vec![
            Tier {
                name: "raw".into(),
                resolution_seconds: 10,
                retention_seconds: 3_610,
                aggregation: Aggregation::Raw,
                bytes_per_sample: 16,
                fixed_bytes_per_series: 8,
            },
            Tier {
                name: "hourly".into(),
                resolution_seconds: 60,
                retention_seconds: 10_000,
                aggregation: Aggregation::Mean,
                bytes_per_sample: 8,
                fixed_bytes_per_series: 4,
            },
        ],
    }
}

#[test]
fn counts_transitions_late_data_and_alignment() {
    let p = plan(&scenario()).unwrap();
    assert_eq!(p.tiers[0].nominal_samples_per_series, 361);
    assert_eq!(p.tiers[0].late_grace_samples_per_series, 3);
    assert_eq!(p.tiers[0].retained_samples_per_series, 364);
    assert_eq!(p.tiers[1].retained_samples_per_series, 107);
    assert!(!p.transitions[0].aligned);
    assert_eq!(p.transitions[0].late_data_seconds, 30);
    assert_eq!(p.transitions[0].target_bucket_start_age_seconds, 3_600);
    assert_eq!(p.transitions[0].target_bucket_end_age_seconds, 3_660);
    assert_eq!(p.transitions[0].bucket_finalization_age_seconds, 3_690);
    assert_eq!(p.raw_samples, 2_000);
    assert_eq!(p.retained_raw_observations, 2_000);
    assert_eq!(p.estimated_resolution_loss_fraction, 0.5325);
    assert_eq!(p.late_grace_samples, 6);
    assert_eq!(p.tiers[0].bytes, 11_664);
    assert_eq!(p.tiers[1].bytes, 1_720);
    assert_eq!(p.total_samples, 942);
    assert_eq!(p.total_bytes, 13_384);
    assert!(p.diagnostics.iter().any(|d| d.contains("unaligned")));
}

#[test]
fn rejects_contradictory_resolution_order() {
    let mut s = scenario();
    s.tiers.swap(0, 1);
    assert!(plan(&s).unwrap_err().contains("strictly increasing"));
}

#[test]
fn reports_expired_horizon_tail_without_counting_it_as_resolution_loss() {
    let s = Scenario {
        name: "short-retention".into(),
        series: 1,
        horizon_seconds: 100,
        as_of_unix_seconds: 0,
        late_data_seconds: 0,
        tiers: vec![
            Tier {
                name: "raw".into(),
                resolution_seconds: 10,
                retention_seconds: 20,
                aggregation: Aggregation::Raw,
                bytes_per_sample: 16,
                fixed_bytes_per_series: 0,
            },
            Tier {
                name: "minute".into(),
                resolution_seconds: 60,
                retention_seconds: 60,
                aggregation: Aggregation::Mean,
                bytes_per_sample: 8,
                fixed_bytes_per_series: 0,
            },
        ],
    };

    let p = plan(&s).unwrap();
    assert_eq!(p.raw_samples, 10);
    assert_eq!(p.retained_raw_observations, 6);
    assert_eq!(p.tiers[1].retained_samples_per_series, 1);
    assert_eq!(p.estimated_resolution_loss_fraction, 5.0 / 9.0);
    assert!(p
        .diagnostics
        .iter()
        .any(|d| d.contains("expire without a retained tier")));
}

#[test]
fn rejects_raw_aggregation_after_the_finest_tier() {
    let mut s = scenario();
    s.tiers[1].aggregation = Aggregation::Raw;
    assert!(plan(&s).unwrap_err().contains("downsampling aggregation"));
}

#[test]
fn uses_as_of_unix_time_to_phase_epoch_aligned_buckets() {
    let mut s = scenario();
    s.as_of_unix_seconds = 10_030;

    let p = plan(&s).unwrap();
    assert!(p.transitions[0].source_aligned);
    assert!(p.transitions[0].aligned);
    assert_eq!(p.transitions[0].target_bucket_start_age_seconds, 3_610);
    assert_eq!(p.transitions[0].target_bucket_end_age_seconds, 3_670);
}

#[test]
fn diagnoses_source_grid_crossing_at_a_nonaligned_cut() {
    let mut s = scenario();
    s.tiers[0].retention_seconds = 3_615;

    let p = plan(&s).unwrap();
    assert!(!p.transitions[0].source_aligned);
    assert!(p.diagnostics.iter().any(|d| d.contains("source grid")));
}
