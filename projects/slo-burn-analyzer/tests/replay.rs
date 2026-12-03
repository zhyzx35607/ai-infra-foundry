use slo_burn_analyzer::{
    Analyzer, BreachCause, BreachInterval, Event, EventSemantics, LateEventPolicy,
    MissingDataPolicy, SloConfig,
};

const CONFIG: &str = include_str!("../fixtures/config.json");

fn config() -> SloConfig {
    serde_json::from_str(CONFIG).expect("fixture configuration is valid")
}

fn assert_rate(actual: Option<f64>, expected: f64) {
    let actual = actual.expect("window has event counts");
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected rate {expected}, got {actual}"
    );
}

fn replay(
    input: &str,
    config: SloConfig,
) -> (Vec<slo_burn_analyzer::Evaluation>, Vec<BreachInterval>) {
    let mut analyzer = Analyzer::new(config).expect("configuration validates");
    let mut evaluations = Vec::new();
    let mut intervals = Vec::new();
    for line in input.lines().filter(|line| !line.trim().is_empty()) {
        let event: Event = serde_json::from_str(line).expect("fixture event is valid");
        let update = analyzer.push(event).expect("event is accepted");
        evaluations.extend(update.evaluations);
        intervals.extend(update.intervals);
    }
    let update = analyzer.finish().expect("replay finishes");
    evaluations.extend(update.evaluations);
    intervals.extend(update.intervals);
    (evaluations, intervals)
}

#[test]
fn healthy_and_short_spike_rates_do_not_create_breach_intervals() {
    let (healthy_evaluations, healthy_intervals) =
        replay(include_str!("../fixtures/healthy.jsonl"), config());
    assert!(healthy_intervals.is_empty());
    assert_eq!(healthy_evaluations.len(), 3);
    for point in healthy_evaluations {
        assert_rate(point.fast_burn_rate, 1.0);
        assert_rate(point.slow_burn_rate, 1.0);
        assert!(!point.breach);
    }

    let (spike_evaluations, spike_intervals) =
        replay(include_str!("../fixtures/short-spike.jsonl"), config());
    assert!(spike_intervals.is_empty());
    let spike = spike_evaluations
        .iter()
        .find(|point| point.timestamp_ms == 5000)
        .expect("spike is evaluated in the fast and slow windows");
    assert_rate(spike.fast_burn_rate, 2.0);
    assert_rate(spike.slow_burn_rate, 1.5);
    assert!(!spike.breach, "the slow window filters the isolated spike");
}

#[test]
fn sustained_burn_reports_hand_calculated_interval_and_depletion() {
    let (evaluations, intervals) =
        replay(include_str!("../fixtures/sustained-burn.jsonl"), config());
    assert_eq!(evaluations.len(), 3);
    assert!(evaluations.iter().all(|point| {
        point
            .fast_burn_rate
            .is_some_and(|rate| (rate - 10.0).abs() < 1e-9)
            && point
                .slow_burn_rate
                .is_some_and(|rate| (rate - 10.0).abs() < 1e-9)
            && point.breach
            && point.projected_full_budget_depletion_ms == Some(10_000)
    }));
    assert_eq!(intervals.len(), 1);
    let interval = &intervals[0];
    assert_eq!((interval.start_ms, interval.end_ms), (4_000, 7_000));
    assert_eq!(interval.evaluation_count, 3);
    assert_rate(interval.peak_fast_burn_rate, 10.0);
    assert_rate(interval.peak_slow_burn_rate, 10.0);
    assert_eq!(interval.projected_full_budget_depletion_ms, Some(10_000));
    assert_eq!(
        interval.causes,
        vec![BreachCause::FastBurnRate, BreachCause::SlowBurnRate]
    );
}

#[test]
fn allowed_out_of_order_event_is_included_before_watermark_finalizes_bucket() {
    let (evaluations, intervals) = replay(include_str!("../fixtures/out-of-order.jsonl"), config());
    let first_breach = evaluations
        .iter()
        .find(|point| point.timestamp_ms == 4_000)
        .expect("slow window warms before first evaluation");
    // Bucket 3 contains the late 3-bad/97-good sample. Its rolling fast
    // window is 3%, while the four-bucket slow window is 2% after the
    // single good sample in bucket 0 and the 100-event spike in bucket 3.
    assert_rate(first_breach.fast_burn_rate, 3.0);
    assert_rate(first_breach.slow_burn_rate, 2.0);
    assert!(first_breach.breach);
    assert_eq!(intervals.len(), 1);
    assert_eq!((intervals[0].start_ms, intervals[0].end_ms), (4_000, 6_000));
    assert_eq!(intervals[0].evaluation_count, 2);
}

#[test]
fn event_before_first_arrival_extends_the_unfinalized_start() {
    let mut cfg = config();
    cfg.fast_window_ms = 1000;
    cfg.slow_window_ms = 2000;
    let input = concat!(
        "{\"timestamp_ms\":3000,\"good\":99,\"bad\":1}\n",
        "{\"timestamp_ms\":2000,\"good\":99,\"bad\":1}\n",
        "{\"timestamp_ms\":5000,\"good\":99,\"bad\":1}\n"
    );
    let (evaluations, intervals) = replay(input, cfg);
    let first = evaluations
        .iter()
        .find(|point| point.timestamp_ms == 4000)
        .expect("warmup begins at the earliest accepted bucket");
    assert_eq!((first.slow_good, first.slow_bad), (198, 2));
    assert_rate(first.fast_burn_rate, 1.0);
    assert_rate(first.slow_burn_rate, 1.0);
    assert!(intervals.is_empty());
}

#[test]
fn empty_window_policy_and_finalized_late_event_policy_are_explicit() {
    let mut empty_config = config();
    empty_config.missing_data_policy = MissingDataPolicy::TreatAsBreach;
    let empty_input = (0..6)
        .map(|index| format!("{{\"timestamp_ms\":{},\"good\":0,\"bad\":0}}", index * 1000))
        .collect::<Vec<_>>()
        .join("\n");
    let (evaluations, intervals) = replay(&empty_input, empty_config);
    assert!(evaluations.iter().all(|point| {
        point.breach && point.fast_burn_rate.is_none() && point.slow_burn_rate.is_none()
    }));
    assert_eq!(intervals.len(), 1);
    assert_eq!(
        intervals[0].causes,
        vec![BreachCause::FastWindowNoData, BreachCause::SlowWindowNoData]
    );

    let mut late_config = config();
    late_config.allowed_lateness_ms = 0;
    let mut drop_analyzer = Analyzer::new(late_config.clone()).unwrap();
    drop_analyzer
        .push(Event {
            timestamp_ms: 0,
            good: 1,
            bad: 0,
        })
        .unwrap();
    drop_analyzer
        .push(Event {
            timestamp_ms: 3_000,
            good: 1,
            bad: 0,
        })
        .unwrap();
    let dropped = drop_analyzer
        .push(Event {
            timestamp_ms: 1_000,
            good: 0,
            bad: 1,
        })
        .unwrap();
    assert_eq!(dropped.dropped_late_events, vec![1_000]);

    late_config.late_event_policy = LateEventPolicy::Error;
    let mut error_analyzer = Analyzer::new(late_config).unwrap();
    error_analyzer
        .push(Event {
            timestamp_ms: 0,
            good: 1,
            bad: 0,
        })
        .unwrap();
    error_analyzer
        .push(Event {
            timestamp_ms: 3_000,
            good: 1,
            bad: 0,
        })
        .unwrap();
    assert!(error_analyzer
        .push(Event {
            timestamp_ms: 1_000,
            good: 0,
            bad: 1,
        })
        .is_err());
}

#[test]
fn config_rejects_unsupported_event_semantics_and_invalid_windows() {
    let mut invalid_target = config();
    invalid_target.target = 1.0;
    assert!(Analyzer::new(invalid_target)
        .err()
        .expect("perfect target is rejected")
        .to_string()
        .contains("strictly between 0 and 1"));

    let mut invalid_semantics = config();
    invalid_semantics.sli.event_semantics = EventSemantics::GoodAndTotalCounts;
    assert!(Analyzer::new(invalid_semantics)
        .err()
        .expect("unsupported semantics fail validation")
        .to_string()
        .contains("disjoint good and bad"));

    let mut invalid_windows = config();
    invalid_windows.fast_window_ms = invalid_windows.slow_window_ms;
    assert!(Analyzer::new(invalid_windows)
        .err()
        .expect("invalid window ordering fails validation")
        .to_string()
        .contains("shorter than slow_window_ms"));

    let mut unaligned_windows = config();
    unaligned_windows.evaluation_interval_ms = 3000;
    assert!(Analyzer::new(unaligned_windows)
        .err()
        .expect("windows must align to bucket boundaries")
        .to_string()
        .contains("multiples of evaluation_interval_ms"));

    let mut excessive_lateness = config();
    excessive_lateness.evaluation_interval_ms = 1;
    excessive_lateness.fast_window_ms = 200_000;
    excessive_lateness.slow_window_ms = 300_000;
    excessive_lateness.allowed_lateness_ms = 100_000;
    assert!(Analyzer::new(excessive_lateness)
        .err()
        .expect("lateness cannot exceed the one-update flush bound")
        .to_string()
        .contains("leave room to flush"));
}

#[test]
fn large_timestamp_jump_is_rejected_before_unbounded_catch_up() {
    let mut cfg = config();
    cfg.allowed_lateness_ms = 0;
    let mut analyzer = Analyzer::new(cfg).unwrap();
    analyzer
        .push(Event {
            timestamp_ms: 0,
            good: 1,
            bad: 0,
        })
        .unwrap();
    let error = analyzer
        .push(Event {
            timestamp_ms: 101_001_000,
            good: 1,
            bad: 0,
        })
        .expect_err("a huge catch-up is bounded");
    assert!(error.to_string().contains("limit is 100000"));
}
