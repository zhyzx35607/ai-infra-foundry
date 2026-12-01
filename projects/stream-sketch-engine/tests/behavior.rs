use stream_sketch_engine::{
    generated_workload, replay, CountMinSketch, Event, FrequencyConfig, HllConfig, HyperLogLog,
    SketchError,
};

#[test]
fn partitioned_merges_match_single_stream_and_bound_error() {
    let events = generated_workload(91, 20_000, 2_000);
    let hll = HllConfig {
        precision: 12,
        seed: 5,
    };
    let cms = FrequencyConfig {
        width: 8192,
        depth: 5,
        seed: 5,
        max_counter: 1_000_000,
    };
    let single = replay(&events, hll.clone(), cms.clone(), 1).unwrap();
    let merged = replay(&events, hll, cms, 7).unwrap();
    assert!((single.distinct_estimate - merged.distinct_estimate).abs() < 1e-9);
    assert!(merged.absolute_error / (merged.exact_distinct as f64) < 0.08);
    assert_eq!(single.frequency_estimates, merged.frequency_estimates);
}

#[test]
fn validates_and_rejects_incompatible_merges() {
    assert!(matches!(
        HyperLogLog::new(HllConfig {
            precision: 3,
            seed: 0
        }),
        Err(SketchError::InvalidPrecision(3))
    ));
    let mut left = HyperLogLog::new(HllConfig {
        precision: 8,
        seed: 1,
    })
    .unwrap();
    let right = HyperLogLog::new(HllConfig {
        precision: 8,
        seed: 2,
    })
    .unwrap();
    assert_eq!(
        left.merge(&right),
        Err(SketchError::IncompatibleConfiguration)
    );
    assert!(CountMinSketch::new(FrequencyConfig {
        width: 8,
        depth: 2,
        seed: 1,
        max_counter: 0
    })
    .is_err());
}

#[test]
fn frequency_counters_saturate_at_configured_bound() {
    let config = FrequencyConfig {
        width: 64,
        depth: 3,
        seed: 4,
        max_counter: 10,
    };
    let mut sketch = CountMinSketch::new(config).unwrap();
    sketch.update(&"hot", 100);
    assert_eq!(sketch.estimate(&"hot"), 10);
}

#[test]
fn jsonl_event_shape_round_trips() {
    let event = Event::Add {
        key: "x".into(),
        count: 3,
    };
    let encoded = serde_json::to_string(&event).unwrap();
    assert_eq!(serde_json::from_str::<Event>(&encoded).unwrap(), event);
}
