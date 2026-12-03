use otel_span_metrics_aggregator::{
    DecoderLimits, EngineConfig, LatePolicy, SpanDecoder, SpanMetricsEngine, WindowConfig,
};

const REPLAY: &str = include_str!("../fixtures/out_of_order.jsonl");

fn run_replay() -> otel_span_metrics_aggregator::EngineReport {
    let mut decoder = SpanDecoder::new(DecoderLimits::default());
    let mut engine = SpanMetricsEngine::new(EngineConfig {
        window: WindowConfig {
            size_nanos: 10_000_000,
            slide_nanos: 10_000_000,
            allowed_lateness_nanos: 5_000_000,
            late_policy: LatePolicy::Drop,
        },
        max_series_per_window: 1,
        ..EngineConfig::default()
    })
    .expect("window configuration is valid");

    for result in decoder.feed(REPLAY.as_bytes()) {
        match result {
            Ok(span) => engine.process_span(span).expect("engine is open"),
            Err(diagnostic) => engine.record_decoder_diagnostic(diagnostic),
        }
    }
    for result in decoder.finish() {
        match result {
            Ok(span) => engine.process_span(span).expect("engine is open"),
            Err(diagnostic) => engine.record_decoder_diagnostic(diagnostic),
        }
    }
    engine.finish();
    engine.report()
}

#[test]
fn out_of_order_replay_finalizes_windows_and_reports_late_and_overflow_data() {
    let report = run_replay();
    assert_eq!(report.windows.len(), 2);
    assert_eq!(report.windows[0].start_nanos, 0);
    assert_eq!(report.windows[0].end_nanos, 10_000_000);
    assert_eq!(report.windows[1].start_nanos, 20_000_000);
    assert_eq!(report.windows[1].end_nanos, 30_000_000);

    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "late_span_dropped"));
    let busy_window = &report.windows[1].metrics;
    assert_eq!(busy_window.dropped_series, 1);
    assert_eq!(busy_window.overflow_mapped_spans, 1);
    assert_eq!(busy_window.dependencies.len(), 1);
    assert_eq!(busy_window.dependencies[0].source, "catalog");
    assert_eq!(busy_window.dependencies[0].target, "frontend");
    assert_eq!(busy_window.dependencies[0].calls, 1);
}

#[test]
fn replay_report_is_byte_for_byte_deterministic() {
    let first = serde_json::to_vec(&run_replay()).expect("report serializes");
    let second = serde_json::to_vec(&run_replay()).expect("report serializes");
    assert_eq!(first, second);
}

#[test]
fn update_policy_accepts_late_spans_in_still_open_windows() {
    let mut engine = SpanMetricsEngine::new(EngineConfig {
        window: WindowConfig {
            size_nanos: 20,
            slide_nanos: 10,
            allowed_lateness_nanos: 10,
            late_policy: LatePolicy::Update,
        },
        ..EngineConfig::default()
    })
    .expect("window configuration is valid");
    let mut decoder = SpanDecoder::new(DecoderLimits::default());
    let spans = decoder.feed(
        br#"{"traceId":"t1","spanId":"s1","name":"first","serviceName":"api","startTimeUnixNano":"22","endTimeUnixNano":"24"}
{"traceId":"t2","spanId":"s2","name":"late","serviceName":"api","startTimeUnixNano":"10","endTimeUnixNano":"12"}"#,
    );
    for result in spans {
        engine
            .process_span(result.expect("span is valid"))
            .expect("engine is open");
    }
    engine.finish();

    let report = engine.report();
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "late_span_updated"));
    let shared_window = report
        .windows
        .iter()
        .find(|window| window.start_nanos == 10)
        .expect("late span shares an open sliding window");
    assert_eq!(shared_window.end_nanos, 30);
    assert_eq!(
        shared_window
            .metrics
            .series
            .iter()
            .map(|series| series.metrics.requests)
            .sum::<u64>(),
        2
    );
}

#[test]
fn update_policy_reports_late_spans_that_arrive_after_all_target_windows_closed() {
    let mut engine = SpanMetricsEngine::new(EngineConfig {
        window: WindowConfig {
            size_nanos: 10,
            slide_nanos: 10,
            allowed_lateness_nanos: 5,
            late_policy: LatePolicy::Update,
        },
        ..EngineConfig::default()
    })
    .expect("window configuration is valid");
    let mut decoder = SpanDecoder::new(DecoderLimits::default());
    let spans = decoder.feed(
        br#"{"traceId":"t1","spanId":"s1","name":"current","serviceName":"api","startTimeUnixNano":"24","endTimeUnixNano":"25"}
{"traceId":"t2","spanId":"s2","name":"expired","serviceName":"api","startTimeUnixNano":"5","endTimeUnixNano":"6"}"#,
    );
    for result in spans {
        engine
            .process_span(result.expect("span is valid"))
            .expect("engine is open");
    }
    engine.finish();

    let report = engine.report();
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "late_span_dropped"));
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].metrics.series[0].metrics.requests, 1);
}
