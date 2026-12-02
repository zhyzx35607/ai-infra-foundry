use otel_tail_sampling_engine::{Config, Engine, Span};
use serde_json::json;
use std::collections::BTreeMap;

fn config() -> Config { serde_json::from_value(json!({"max_traces":1,"max_buffer_bytes":10000,"policies":[{"name":"errors","policy":{"kind":"error"}}]})).unwrap() }
fn span(id: &str, end: bool) -> Span { Span { trace_id:id.into(), span_id:"s".into(), start_time_unix_nano:0, end_time_unix_nano:1, status:"error".into(), attributes:BTreeMap::new(), sampled_end:end } }

#[test]
fn bounded_eviction_reports_incomplete_and_retains_completed_error() {
    let mut e=Engine::new(config()).unwrap();
    assert!(e.ingest(span("a",false)).is_empty());
    let decisions=e.ingest(span("b",true));
    assert_eq!(decisions.len(),2);
    assert!(e.finish().is_empty());
    assert_eq!(e.counters.evictions,1);
    assert_eq!(e.counters.incomplete_traces,1);
    assert!(decisions.iter().any(|d| d.trace_id == "a" && !d.complete && d.matched_policies == ["errors"]));
    assert_eq!(e.buffered_traces(),0);
}

#[test]
fn parses_otlp_attribute_value_and_timestamps() {
    let v=json!({"resourceSpans":[{"scopeSpans":[{"spans":[{"traceId":"abc","spanId":"def","startTimeUnixNano":"10","endTimeUnixNano":"20","status":{"code":2},"attributes":[{"key":"x","value":{"stringValue":"y"}}]}]}]}]});
    let parsed=otel_tail_sampling_engine::parse_spans(&v).unwrap();
    assert_eq!(parsed[0].attributes["x"], json!("y"));
    assert_eq!(parsed[0].status,"error");
}
