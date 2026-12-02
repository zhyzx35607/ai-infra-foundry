use event_time_interval_join::{Event, IntervalJoin, JoinConfig, LateOutcome, LatePolicy};

fn config() -> JoinConfig {
    JoinConfig {
        before: 2,
        after: 3,
        max_events_per_key: 3,
        late_policy: LatePolicy::Drop,
    }
}

#[test]
fn inclusive_boundaries_duplicates_and_stable_order() {
    let mut settings = config();
    settings.max_events_per_key = 8;
    let mut join =
        IntervalJoin::new(settings, |v: &String| v.clone(), |v: &String| v.clone()).unwrap();
    join.push_left(Event {
        timestamp: 10,
        value: "x".into(),
    })
    .unwrap();
    join.push_left(Event {
        timestamp: 10,
        value: "x".into(),
    })
    .unwrap();
    for t in [7, 8, 12, 13, 14] {
        let result = join
            .push_right(Event {
                timestamp: t,
                value: "x".into(),
            })
            .unwrap();
        let expected = if (8..=13).contains(&t) { 2 } else { 0 };
        assert_eq!(result.matches.len(), expected);
    }
    assert_eq!(join.metrics().matches, 6);
}

#[test]
fn watermarks_evict_and_classify_late_data() {
    let mut join =
        IntervalJoin::new(config(), |v: &String| v.clone(), |v: &String| v.clone()).unwrap();
    join.push_left(Event {
        timestamp: 1,
        value: "x".into(),
    })
    .unwrap();
    join.advance_left_watermark(20).unwrap();
    join.advance_right_watermark(20).unwrap();
    assert_eq!(join.metrics().retained_events, 0);
    assert_eq!(join.metrics().evicted_events, 1);
    let result = join
        .push_right(Event {
            timestamp: 1,
            value: "x".into(),
        })
        .unwrap();
    assert_eq!(result.late, LateOutcome::Dropped);
    assert_eq!(join.metrics().dropped_late, 1);
}

#[test]
fn late_emit_and_error_are_observable_and_bounded() {
    let mut emit = config();
    emit.late_policy = LatePolicy::Emit;
    let mut join = IntervalJoin::new(emit, |v: &String| v.clone(), |v: &String| v.clone()).unwrap();
    join.advance_left_watermark(20).unwrap();
    let result = join
        .push_right(Event {
            timestamp: 1,
            value: "x".into(),
        })
        .unwrap();
    assert_eq!(result.late, LateOutcome::Emitted);
    assert_eq!(join.metrics().emitted_late, 1);

    let mut error = config();
    error.late_policy = LatePolicy::Error;
    let mut join =
        IntervalJoin::new(error, |v: &String| v.clone(), |v: &String| v.clone()).unwrap();
    join.advance_left_watermark(20).unwrap();
    assert!(join
        .push_right(Event {
            timestamp: 1,
            value: "x".into()
        })
        .is_err());
    assert_eq!(join.metrics().rejected_late, 1);
}

#[test]
fn capacity_and_watermark_monotonicity_are_enforced() {
    let mut join =
        IntervalJoin::new(config(), |v: &String| v.clone(), |v: &String| v.clone()).unwrap();
    for _ in 0..3 {
        join.push_left(Event {
            timestamp: 1,
            value: "x".into(),
        })
        .unwrap();
    }
    assert!(join
        .push_left(Event {
            timestamp: 1,
            value: "x".into()
        })
        .is_err());
    join.advance_left_watermark(10).unwrap();
    assert!(join.advance_left_watermark(9).is_err());
}
