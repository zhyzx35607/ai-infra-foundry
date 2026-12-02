use perf_ring_buffer_analyzer::{analyze, parse, Limits};

const FIXTURE: &[u8] = include_bytes!("../fixtures/burst.json");

#[test]
fn burst_has_exact_overrun_and_bounded_occupancy() {
    let manifest = parse(FIXTURE, &Limits::default()).unwrap();
    let report = analyze(&manifest, &Limits::default()).unwrap();
    assert_eq!(report.produced_samples, 5);
    assert_eq!(report.drained_samples, 2);
    assert_eq!(report.predicted_lost_samples, 2);
    assert_eq!(report.observed_lost_samples, 2);
    assert_eq!(report.peak_occupancy_samples, 3);
    assert_eq!(report.final_occupancy_samples, 1);
    assert!(report.occupancy_within_capacity);
    assert_eq!(report.segment_losses[0].predicted_lost_samples, 2);
    assert_eq!(report.segment_losses[1].predicted_lost_samples, 0);
    assert_eq!(report.sensitivity[0].change, "capacity_2x");
    assert_eq!(report.sensitivity[0].loss_reduction_samples, 2);
}

#[test]
fn parser_rejects_malformed_versions_units_and_resource_limits() {
    let limits = Limits {
        max_input_bytes: 128,
        ..Limits::default()
    };
    assert!(parse(&b"{"[..], &Limits::default())
        .unwrap_err()
        .contains("malformed JSON"));
    assert!(parse(FIXTURE, &limits).unwrap_err().contains("exceeds"));
    let mut value: serde_json::Value = serde_json::from_slice(FIXTURE).unwrap();
    value["version"] = 2.into();
    assert!(parse(value.to_string().as_bytes(), &Limits::default())
        .unwrap_err()
        .contains("version"));
    value["version"] = 1.into();
    value["time_unit"] = "ms".into();
    assert!(parse(value.to_string().as_bytes(), &Limits::default())
        .unwrap_err()
        .contains("time_unit"));
    let limits = Limits {
        max_rate_segments: 1,
        ..Limits::default()
    };
    assert!(parse(FIXTURE, &limits)
        .unwrap_err()
        .contains("producer_rates"));
    let limits = Limits {
        max_model_steps: 3,
        ..Limits::default()
    };
    assert!(parse(FIXTURE, &limits)
        .unwrap_err()
        .contains("model step limit"));
}
