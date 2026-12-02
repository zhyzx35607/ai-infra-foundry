use otel_exemplar_correlator::{correlate_readers, Classification, Limits};
use std::io::Cursor;

const METRICS: &str = r#"{"metric":"requests","points":[{"timestamp_unix_nano":20,"exemplars":[{"trace_id":"11111111111111111111111111111111","span_id":"aaaaaaaaaaaaaaaa","timestamp_unix_nano":20,"sampled":true},{"trace_id":"22222222222222222222222222222222","span_id":"bbbbbbbbbbbbbbbb","timestamp_unix_nano":20},{"trace_id":"11111111111111111111111111111111","span_id":"cccccccccccccccc","timestamp_unix_nano":20},{"trace_id":"11111111111111111111111111111111","span_id":"dddddddddddddddd","timestamp_unix_nano":40}]}]}"#;
const SPANS: &str = r#"{"trace_id":"11111111111111111111111111111111","span_id":"aaaaaaaaaaaaaaaa","start_time_unix_nano":10,"end_time_unix_nano":30,"sampled":true}
{"trace_id":"11111111111111111111111111111111","span_id":"cccccccccccccccc","start_time_unix_nano":10,"end_time_unix_nano":30}
{"trace_id":"11111111111111111111111111111111","span_id":"cccccccccccccccc","start_time_unix_nano":10,"end_time_unix_nano":30}
{"trace_id":"11111111111111111111111111111111","span_id":"dddddddddddddddd","start_time_unix_nano":10,"end_time_unix_nano":30}"#;

#[test]
fn classifies_real_streams_and_enforces_bounds() {
    let report = correlate_readers(
        Cursor::new(METRICS),
        Cursor::new(SPANS),
        2,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(report.coverage.exemplars, 4);
    assert_eq!(report.coverage.matched, 1);
    assert_eq!(report.coverage.missing_span, 1);
    assert_eq!(report.coverage.duplicate_span, 1);
    assert_eq!(report.coverage.timestamp_out_of_window, 1);
    assert_eq!(
        report.diagnostics[0].classification,
        Classification::Matched
    );
    let limits = Limits {
        max_line_bytes: 24,
        max_total_bytes: 1024,
        max_records: 10,
        max_exemplars: 10,
    };
    let error = correlate_readers(Cursor::new(METRICS), Cursor::new(SPANS), 0, limits).unwrap_err();
    assert!(error
        .to_string()
        .contains("metric line 1 exceeds 24 byte limit"));
}

#[test]
fn output_is_deterministic_and_malformed_is_explicit() {
    let run = || {
        serde_json::to_vec(
            &correlate_readers(
                Cursor::new(METRICS),
                Cursor::new(SPANS),
                2,
                Limits::default(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(run(), run());
    let err = correlate_readers(
        Cursor::new("{bad}\n"),
        Cursor::new(""),
        0,
        Limits::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("malformed metric JSONL at line 1"));
}
