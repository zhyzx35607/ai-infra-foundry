use embedding_drift_monitor::{
    compare, compare_slice, ingest, ingest_with_options, IngestOptions, MissingValuePolicy, Policy,
    Summary,
};
use std::io::Cursor;

fn unit_values(count: usize) -> Vec<f64> {
    let mut state = 0x4d595df4d0f33173_u64;
    (0..count)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 11) as f64 / (u64::MAX >> 11) as f64) - 0.5
        })
        .collect()
}

fn distribution(kind: &str, count: usize) -> Summary {
    let mut summary = Summary::with_sketch(2, 48, 12, 304).unwrap();
    let noise = unit_values(count);
    for value in noise {
        let scale = if kind == "variance" { 4.0 } else { 1.0 };
        let shift = if kind == "mean" { 0.8 } else { 0.0 };
        let vector = [
            0.1 + value * 0.2 * scale + shift,
            -0.2 + value * 0.3 * scale,
        ];
        summary.add(&vector, count as u64).unwrap();
    }
    summary
}

#[test]
fn deterministic_reference_is_stable_and_reports_distribution_metrics() {
    let reference = distribution("base", 2048);
    let current = distribution("base", 2048);
    let report = compare(&reference, &current, &Policy::default()).unwrap();

    assert_eq!(report.status, "stable");
    assert_eq!(report.severity, "stable");
    assert_eq!(
        serde_json::to_string(&report).unwrap(),
        serde_json::to_string(
            &compare(&reference, &distribution("base", 2048), &Policy::default()).unwrap()
        )
        .unwrap()
    );
    assert!(report.centroid_cosine_shift.is_finite());
    assert!(report.max_psi.is_finite());
    assert!(report.max_wasserstein.is_finite());
    assert!(report.max_sliced_mmd.is_finite());
}

#[test]
fn detects_mean_and_variance_changes_with_increased_severity() {
    let reference = distribution("base", 2048);
    let policy = Policy::default();
    let mean_report = compare(&reference, &distribution("mean", 2048), &policy).unwrap();
    let variance_report = compare(&reference, &distribution("variance", 2048), &policy).unwrap();

    assert_eq!(mean_report.status, "drift_detected");
    assert_eq!(variance_report.status, "drift_detected");
    assert_eq!(mean_report.severity, "critical");
    assert_eq!(variance_report.severity, "critical");
    assert!(mean_report.centroid_cosine_shift > 0.0);
    assert!(mean_report.max_psi > 0.0 || mean_report.max_wasserstein > 0.0);
    assert!(variance_report.max_psi > 0.0 || variance_report.max_wasserstein > 0.0);
    assert_ne!(mean_report.severity, "stable");
    assert_ne!(variance_report.severity, "stable");

    let variance_only = Policy {
        standardized_shift: 1e100,
        histogram_cdf: 1e100,
        projection_shift: 1e100,
        centroid_cosine_shift: 1e100,
        psi: 1e100,
        wasserstein: 1e100,
        sliced_mmd: 1e100,
        ..Policy::default()
    };
    let high = compare(&reference, &distribution("variance", 2048), &variance_only).unwrap();
    assert_eq!(high.severity, "high");

    let centroid_only = Policy {
        standardized_shift: 1e100,
        histogram_cdf: 1e100,
        variance_ratio: 1e100,
        projection_shift: 1e100,
        centroid_cosine_shift: 1e-12,
        psi: 1e100,
        wasserstein: 1e100,
        sliced_mmd: 1e100,
        ..Policy::default()
    };
    let moderate = compare(&reference, &distribution("mean", 2048), &centroid_only).unwrap();
    assert_eq!(moderate.status, "drift_detected");
    assert_eq!(moderate.severity, "moderate");

    let insufficient = Policy {
        min_samples: 2049,
        ..Policy::default()
    };
    let report = compare(&reference, &reference, &insufficient).unwrap();
    assert_eq!(report.status, "insufficient_evidence");
    assert_eq!(report.severity, "insufficient_evidence");
}

#[test]
fn validates_dimension_schema_and_fixed_memory_bound() {
    let mut summary = Summary::new(2, 16).unwrap();
    let retained = summary.retained_bytes();
    for _ in 0..20_000 {
        summary.add(&[0.0, 1.0], 20_000).unwrap();
    }
    assert_eq!(summary.retained_bytes(), retained);
    assert!(summary.add(&[0.0, 1.0], 20_000).is_err());
    assert!(summary.add(&[0.0], 20_001).is_err());

    let incompatible = Summary::new(3, 16).unwrap();
    assert!(compare(&summary, &incompatible, &Policy::default()).is_err());
    let mut old_schema = summary.clone();
    old_schema.schema_version = 1;
    assert!(compare(&old_schema, &summary, &Policy::default()).is_err());

    let malformed = Cursor::new("[1,\"bad\"]\n");
    assert!(ingest(malformed, &mut summary, 20_001, 100).is_err());
    assert!(ingest(Cursor::new("[1]\n"), &mut summary, 20_001, 100).is_err());
    let oversized_line = format!("[{}]", "0,".repeat(60));
    assert!(ingest(Cursor::new(oversized_line), &mut summary, 20_001, 100).is_err());

    let mut numeric_edge = Summary::new(1, 8).unwrap();
    numeric_edge.add(&[1e308], 2).unwrap();
    assert!(numeric_edge.add(&[-1e308], 2).is_err());
    assert_eq!(numeric_edge.count, 1);
    assert_eq!(numeric_edge.histograms[0].total(), 1);
}

fn options(policy: MissingValuePolicy, max_slices: usize) -> IngestOptions {
    IngestOptions {
        max_samples: 100,
        max_line_bytes: 256,
        max_slices,
        slice_field: Some("tenant".into()),
        missing_policy: policy,
    }
}

#[test]
fn missing_values_and_slice_comparison_follow_the_configured_policy() {
    let input = concat!(
        "{\"tenant\":\"alpha\",\"embedding\":[0.1,0.2]}\n",
        "{\"tenant\":\"alpha\",\"embedding\":[0.2,0.3]}\n",
        "{\"tenant\":\"beta\",\"embedding\":[0.8,0.9]}\n",
        "{\"tenant\":\"beta\",\"embedding\":[null,0.9]}\n",
    );
    let mut reference = Summary::with_limits(2, 16, 8, 304, 4).unwrap();
    let error = ingest_with_options(
        Cursor::new(input),
        &mut reference,
        &options(MissingValuePolicy::Reject, 4),
    );
    assert!(error.is_err());

    let mut reference = Summary::with_limits(2, 16, 8, 304, 4).unwrap();
    let count = ingest_with_options(
        Cursor::new(input),
        &mut reference,
        &options(MissingValuePolicy::DropRow, 4),
    )
    .unwrap();
    assert_eq!(count, 3);
    assert_eq!(reference.slices["alpha"].count, 2);
    assert_eq!(reference.slices["beta"].count, 1);
    let retained_with_slices = reference.retained_bytes();
    for _ in 0..100 {
        reference
            .add_labeled(&[0.15, 0.25], 1_000, Some("alpha"))
            .unwrap();
    }
    assert_eq!(reference.retained_bytes(), retained_with_slices);

    let mut slice_limited = Summary::with_limits(2, 16, 8, 304, 1).unwrap();
    let labels = concat!(
        "{\"tenant\":\"alpha\",\"embedding\":[0.1,0.2]}\n",
        "{\"tenant\":\"beta\",\"embedding\":[0.8,0.9]}\n",
    );
    assert!(ingest_with_options(
        Cursor::new(labels),
        &mut slice_limited,
        &options(MissingValuePolicy::Reject, 1),
    )
    .is_err());
    assert_eq!(slice_limited.slices.len(), 1);

    let mut zero_filled = Summary::with_limits(2, 16, 8, 304, 4).unwrap();
    ingest_with_options(
        Cursor::new("{\"tenant\":\"beta\",\"embedding\":[null,0.9]}\n"),
        &mut zero_filled,
        &options(MissingValuePolicy::Zero, 4),
    )
    .unwrap();
    assert_eq!(zero_filled.dimensions[0].mean, 0.0);

    let mut current = Summary::with_limits(2, 16, 8, 304, 4).unwrap();
    ingest_with_options(
        Cursor::new(
            "{\"tenant\":\"alpha\",\"embedding\":[1.1,0.2]}\n{\"tenant\":\"alpha\",\"embedding\":[1.2,0.3]}\n",
        ),
        &mut current,
        &options(MissingValuePolicy::Zero, 4),
    )
    .unwrap();
    let policy = Policy {
        min_samples: 1,
        ..Policy::default()
    };
    let report = compare_slice(&reference, &current, &policy, "alpha").unwrap();
    assert_eq!(report.status, "drift_detected");
    assert!(report.centroid_cosine_shift > 0.0);
}
