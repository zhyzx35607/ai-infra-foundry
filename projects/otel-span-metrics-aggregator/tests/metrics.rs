use std::collections::BTreeMap;

use otel_span_metrics_aggregator::metrics::{LatencyHistogram, MetricAccumulator};
use otel_span_metrics_aggregator::{Span, SpanStatus};
use serde_json::{json, Value};

fn span(id: &str, route: &str, status: SpanStatus, duration_nanos: u64) -> Span {
    Span {
        trace_id: format!("trace-{id}"),
        span_id: format!("span-{id}"),
        parent_span_id: None,
        service_name: "checkout".to_owned(),
        name: "request".to_owned(),
        start_time_unix_nano: 1_000_000_000,
        end_time_unix_nano: 1_000_000_000 + duration_nanos,
        status,
        attributes: BTreeMap::from([("http.route".to_owned(), json!(route))]),
    }
}

#[test]
fn histograms_merge_cumulative_buckets_and_reject_mismatched_bounds() {
    let mut left = LatencyHistogram::new(vec![0.1, 0.3]);
    left.observe(0.05);
    left.observe(0.25);

    let mut right = LatencyHistogram::new(vec![0.1, 0.3]);
    right.observe(0.5);
    left.merge(&right).unwrap();

    assert_eq!(left.count, 3);
    assert!((left.sum_seconds - 0.8).abs() < 1e-12);
    assert_eq!(
        left.buckets
            .iter()
            .map(|bucket| bucket.count)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );

    let incompatible = LatencyHistogram::new(vec![0.1, 0.2]);
    assert!(left.merge(&incompatible).is_err());
}

#[test]
fn aggregation_enforces_budget_and_serializes_sorted_metric_arrays() {
    let mut accumulator = MetricAccumulator::new(1, vec![0.1, 1.0]);
    accumulator.record_span(&span("1", "/ok", SpanStatus::Ok, 50_000_000));
    accumulator.record_span(&span("2", "/fail", SpanStatus::Error, 2_000_000_000));
    accumulator.record_span(&span("3", "/fail", SpanStatus::Error, 3_000_000_000));
    accumulator.record_dependency("frontend", "checkout");
    accumulator.record_dependency("checkout", "database");

    let report = accumulator.snapshot();
    assert_eq!(report.series.len(), 2);
    assert_eq!(report.dropped_series, 2);
    assert_eq!(report.overflow_mapped_spans, 2);
    assert_eq!(report.dependencies.len(), 2);
    assert_eq!(report.dropped_dependency_edges, 1);

    let json: Value = serde_json::to_value(&accumulator).unwrap();
    assert!(json["series"].is_array());
    assert!(json["dependencies"].is_array());
    let dependency_sources = json["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["source"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(dependency_sources, ["__overflow__", "frontend"]);

    let regular = report
        .series
        .iter()
        .find(|series| series.key.route == "/ok")
        .unwrap();
    assert_eq!(regular.metrics.requests, 1);
    assert_eq!(regular.metrics.errors, 0);
    assert_eq!(regular.metrics.error_rate, 0.0);
    assert_eq!(regular.metrics.duration.count, 1);
    assert_eq!(regular.metrics.exemplars.len(), 1);

    let overflow = report
        .series
        .iter()
        .find(|series| series.key.route == "__overflow__")
        .unwrap();
    assert_eq!(overflow.metrics.error_rate, 1.0);

    let mut http_error = span("4", "/server-error", SpanStatus::Ok, 10_000_000);
    http_error
        .attributes
        .insert("http.response.status_code".to_owned(), json!(503));
    let mut status_metrics = MetricAccumulator::new(2, vec![0.1]);
    status_metrics.record_span(&http_error);
    let status_report = status_metrics.snapshot();
    let status_series = &status_report.series[0];
    assert_eq!(status_series.key.status, "error");
    assert_eq!(status_series.metrics.error_rate, 1.0);
}
